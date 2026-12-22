//! Mock-only native supervision; never an application module.

#[cfg(all(feature = "server", target_os = "macos"))]
#[path = "mock_run_ownership.rs"]
pub(crate) mod ownership;

// Absolute milliseconds in the owners' shared OS monotonic clock domain.
// Relative Rust Instants must not be serialized between processes.
struct Scope {
    deadline: u64,
    execution_ms: u64,
    executing: bool,
    grace_ms: u64,
    stopped_at: Option<u64>,
    announce_transition: bool,
}

impl Scope {
    fn new(
        start: u64,
        preparation_ms: u64,
        execution_ms: u64,
        grace_ms: u64,
    ) -> Result<Self, &'static str> {
        if !(1..=300_000).contains(&preparation_ms)
            || !(1..=600_000).contains(&execution_ms)
            || !(1..=10_000).contains(&grace_ms)
        {
            return Err("mock_supervision_invalid_limits");
        }
        Ok(Self {
            deadline: start
                .checked_add(preparation_ms)
                .ok_or("mock_supervision_clock_overflow")?,
            execution_ms,
            executing: false,
            grace_ms,
            stopped_at: None,
            announce_transition: false,
        })
    }

    fn clip(&mut self, now: u64, local_ms: u64) -> Result<u64, &'static str> {
        if now >= self.deadline {
            self.stop(self.deadline);
        }
        if self.stopped_at.is_some() {
            return Err("mock_supervision_stopped");
        }
        Ok(local_ms.min(self.deadline - now))
    }

    fn execute(&mut self, now: u64) -> Result<(), &'static str> {
        self.clip(now, 1)?;
        if self.executing {
            self.stop(now);
            return Err("mock_supervision_duplicate_transition");
        }
        let Some(deadline) = now.checked_add(self.execution_ms) else {
            self.stop(now);
            return Err("mock_supervision_clock_overflow");
        };
        self.executing = true;
        self.deadline = deadline;
        Ok(())
    }

    fn stop(&mut self, now: u64) {
        self.stopped_at.get_or_insert(now.min(self.deadline));
    }

    fn grace_remaining(&self, now: u64) -> u64 {
        self.stopped_at.map_or(0, |start| {
            self.grace_ms.saturating_sub(now.saturating_sub(start))
        })
    }
}

const OWNER_LEASE_MS: u64 = 1_000;

fn recorded_stop_cause(log: &std::path::Path, process: &str) -> String {
    let prefix = format!("{process} stop: ");
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .unwrap_or_else(|| panic!("{process} recorded no stop cause"))
        .to_owned()
}

fn recorded_silence(log: &std::path::Path, process: &str, peer: &str) -> Option<u64> {
    let prefix = format!("{process} lease: {peer} silent ");
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .and_then(|rest| rest.split_once(" ms,"))
        .and_then(|(silent, _)| silent.parse().ok())
}

#[cfg(target_os = "macos")]
use mac::{
    expired, group_absent, in_execution_window, monotonic_ms, record_lease, record_stop, run_anchor,
};

#[cfg(target_os = "macos")]
mod mac {
    use super::{Scope, OWNER_LEASE_MS};
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::os::{fd::AsRawFd, unix::net::UnixStream};
    use std::process::{Child, Command};
    use std::sync::mpsc;

    #[link(name = "proc")]
    extern "C" {
        fn proc_listpids(kind: u32, group: u32, buffer: *mut i32, bytes: i32) -> i32;
    }
    extern "C" {
        fn getpgrp() -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
        fn raise(signal: i32) -> i32;
        fn clock_gettime(clock: u32, output: *mut i64) -> i32;
        fn fcntl(fd: i32, command: i32, ...) -> i32;
        fn read(fd: i32, data: *mut std::ffi::c_void, size: usize) -> isize;
        fn write(fd: i32, data: *const std::ffi::c_void, size: usize) -> isize;
    }

    pub(super) fn monotonic_ms() -> u64 {
        let mut time = [0_i64; 2];
        // CLOCK_MONOTONIC and timespec from the installed Darwin SDK.
        if unsafe { clock_gettime(6, time.as_mut_ptr()) } != 0
            || time[0] < 0
            || !(0..1_000_000_000).contains(&time[1])
        {
            std::process::exit(78);
        }
        (time[0] as u64) * 1_000 + (time[1] as u64) / 1_000_000
    }

    // Reads the clock after the caller has read the frame. The sender stamped
    // the deadline from a clock read that can postdate the turn's own reading.
    pub(super) fn in_execution_window(deadline: u64, execution_ms: u64) -> bool {
        let now = monotonic_ms();
        deadline > now && deadline <= now.saturating_add(execution_ms)
    }

    pub(super) fn group_absent(group: i32) -> bool {
        group > 1
            && unsafe { kill(-group, 0) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(3) // ESRCH, not EPERM.
    }

    fn anchor_alone(group: i32) -> bool {
        let mut members = [0_i32; 4096];
        let capacity = std::mem::size_of_val(&members) as i32;
        // PROC_PGRP_ONLY: bounded kernel enumeration, never a direct-child list.
        let bytes = unsafe { proc_listpids(2, group as u32, members.as_mut_ptr(), capacity) };
        if bytes <= 0 || bytes >= capacity || bytes % 4 != 0 {
            return false;
        }
        let members = &members[..bytes as usize / 4];
        members == [group]
    }

    pub(super) fn expired(scope: &Scope) -> &'static str {
        if scope.executing {
            "execution deadline"
        } else {
            "preparation deadline"
        }
    }

    fn terminate_own_group(group: i32, cause: &str) -> ! {
        record_stop("anchor", cause);
        // Only the live group leader signals its own pinned group. Stored PGIDs
        // never confer signal authority to either external owner.
        if group > 1
            && group == std::process::id() as i32
            && unsafe { getpgrp() } == group
            && unsafe { kill(-group, 9) } == 0
        {
            // The group signal reaches this process through a thread XNU picks,
            // which under load can run after the fallback below.
            sigkill_this_thread();
            // Do not race the pending group signal with an ordinary exit.
            // If it does not arrive, report unknown rather than success.
            std::thread::sleep(std::time::Duration::from_millis(100));
            record("anchor outlived its own SIGKILL\n");
        }
        // A failed signal or identity mismatch is containment-unknown.
        std::process::exit(78);
    }

    // Aimed at this thread, SIGKILL ends the process before this thread runs
    // on, unless another thread is already ending it.
    pub(super) fn sigkill_this_thread() {
        unsafe { raise(9) };
    }

    // A pipe or terminal on stderr could block this process before it signals
    // its group; a regular file cannot.
    fn record(line: &str) {
        if std::fs::metadata("/dev/fd/2").is_ok_and(|stderr| stderr.is_file()) {
            let _ = std::io::stderr().write_all(line.as_bytes());
        }
    }

    pub(super) fn record_stop(process: &str, cause: &str) {
        record(&format!("{process} stop: {cause}\n"));
    }

    pub(super) fn record_lease(process: &str, peer: &str, silent: u64, turn: u64) {
        record(&format!(
            "{process} lease: {peer} silent {silent} ms, previous turn {turn} ms ago\n"
        ));
    }

    fn event(owners: &mut [UnixStream; 2], op: u8, value: u64, group: i32) {
        let frame = [&[op], value.to_le_bytes().as_slice()].concat();
        for owner in owners {
            if owner.write_all(&frame).is_err() {
                terminate_own_group(group, "owner write failed");
            }
        }
    }

    pub(super) fn run_anchor(
        mut payload: Command,
        mut owners: [UnixStream; 2],
        mut scope: Scope,
    ) -> ! {
        let group = std::process::id() as i32;
        if unsafe { getpgrp() } != group || group <= 1 {
            std::process::exit(78);
        }
        for owner in &owners {
            // F_GETFD / FD_CLOEXEC: payloads must not keep owner channels alive.
            let flags = unsafe { fcntl(owner.as_raw_fd(), 1) };
            if flags < 0 || flags & 1 == 0 || owner.set_nonblocking(true).is_err() {
                terminate_own_group(group, "startup");
            }
        }
        let (mut gate, child_gate) =
            UnixStream::pair().unwrap_or_else(|_| terminate_own_group(group, "startup"));
        gate.set_nonblocking(true)
            .unwrap_or_else(|_| terminate_own_group(group, "startup"));
        // The worker may block in spawn/exec, but never owns deadline progress.
        // The pre-exec child cannot run payload initialization before the native
        // polling owner releases this private gate. Only async-signal-safe calls
        // are permitted here, since the parent now has a spawn worker thread.
        unsafe {
            payload.pre_exec(move || {
                let fd = child_gate.as_raw_fd();
                let mut release = 0_u8;
                if write(fd, std::ptr::from_ref(&1_u8).cast(), 1) != 1
                    || read(fd, std::ptr::from_mut(&mut release).cast(), 1) != 1
                    || release != 1
                {
                    return Err(std::io::Error::from_raw_os_error(22));
                }
                Ok(())
            });
        }
        let mut payload = Some(payload);
        let mut spawning = None;
        let mut gate_released = false;
        event(&mut owners, 6, group as u64, group);
        let mut last_seen = [monotonic_ms(); 2];
        let mut frames = [[0; 9]; 2];
        let mut used = [0; 2];
        let mut started = [false; 2];
        let mut transitions = [None; 2];
        let mut retiring = [false; 2];
        let mut child: Option<Child> = None;
        let mut exited = false;
        let mut payload_absent_reported = false;
        let stalled =
            std::env::var("SOUNDROBE_NATIVE_CONTROL").as_deref() == Ok("final-stalled-anchor");
        let mut turn_started = monotonic_ms();
        loop {
            let mut now = monotonic_ms();
            if stalled {
                // As if a loaded machine descheduled the anchor for 100 ms right
                // after this reading, so frames sent in that time are stamped after it.
                now = now.saturating_sub(100);
            }
            let turn = now.saturating_sub(std::mem::replace(&mut turn_started, now));
            if scope.clip(now, 1).is_err() {
                terminate_own_group(group, expired(&scope));
            }
            if last_seen
                .iter()
                .any(|t| now.saturating_sub(*t) >= OWNER_LEASE_MS)
            {
                for (owner, seen) in last_seen.iter().enumerate() {
                    let silent = now.saturating_sub(*seen);
                    if silent >= OWNER_LEASE_MS {
                        record_lease("anchor", &format!("owner {owner}"), silent, turn);
                    }
                }
                terminate_own_group(group, "lease");
            }
            for i in 0..2 {
                // One fixed frame per owner per turn; traffic cannot starve time checks.
                match owners[i].read(&mut frames[i][used[i]..]) {
                    Ok(0) => terminate_own_group(group, "eof"),
                    Ok(n) => used[i] += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => terminate_own_group(group, "read error"),
                }
                if used[i] != 9 {
                    continue;
                }
                used[i] = 0;
                let op = frames[i][0];
                let value = u64::from_le_bytes(frames[i][1..].try_into().unwrap());
                match op {
                    1 if started[i] && value == 0 => {}
                    5 if !started[i] && value == scope.deadline => started[i] = true,
                    2 if child.is_some()
                        && !scope.executing
                        && transitions[i].is_none()
                        && in_execution_window(value, scope.execution_ms) =>
                    {
                        transitions[i] = Some(value)
                    }
                    3 if child.is_some() && exited && !retiring[i] && value == 0 => {
                        retiring[i] = true
                    }
                    4 if value == 0 => terminate_own_group(group, "stop"),
                    _ => terminate_own_group(group, "invalid frame"),
                }
                last_seen[i] = now;
            }
            if started == [true; 2] && child.is_none() && spawning.is_none() {
                if scope.clip(monotonic_ms(), 1).is_err() {
                    terminate_own_group(group, expired(&scope));
                }
                let mut command = payload
                    .take()
                    .unwrap_or_else(|| terminate_own_group(group, "payload consumed"));
                let (tx, rx) = mpsc::sync_channel(1);
                spawning = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(command.spawn());
                });
            }
            if spawning.is_some() && !gate_released {
                let mut ready = [0];
                match gate.read(&mut ready) {
                    Ok(1) if ready == [1] => {
                        if scope.clip(monotonic_ms(), 1).is_err() {
                            terminate_own_group(group, expired(&scope));
                        }
                        gate.write_all(&[1])
                            .unwrap_or_else(|_| terminate_own_group(group, "gate"));
                        gate_released = true;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    _ => terminate_own_group(group, "gate"),
                }
            }
            if let Some(receiver) = &spawning {
                match receiver.try_recv() {
                    Ok(Ok(spawned)) if gate_released => {
                        event(&mut owners, 7, u64::from(spawned.id()), group);
                        child = Some(spawned);
                        spawning = None;
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                    _ => terminate_own_group(group, "spawn failed"),
                }
            }
            if !scope.executing && transitions.iter().all(Option::is_some) {
                if transitions[0] != transitions[1] || scope.execute(monotonic_ms()).is_err() {
                    terminate_own_group(group, "transition rejected");
                }
                scope.deadline = scope.deadline.min(transitions[0].unwrap());
                if scope.announce_transition {
                    event(&mut owners, 10, scope.deadline, group);
                }
            }
            if let Some(child) = &mut child {
                if !exited {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if !status.success() {
                                terminate_own_group(group, "payload failed");
                            }
                            exited = true;
                            event(&mut owners, 8, 0, group);
                        }
                        Ok(None) => {}
                        Err(_) => terminate_own_group(group, "wait failed"),
                    }
                }
            }
            // Once only the anchor remains, no trusted payload writer can fork
            // again. Owners may durably stage evidence before joint retirement.
            if exited
                && scope.announce_transition
                && !payload_absent_reported
                && anchor_alone(group)
            {
                payload_absent_reported = true;
                event(&mut owners, 16, 0, group);
            }
            if retiring == [true; 2] && anchor_alone(group) {
                if scope.clip(monotonic_ms(), 1).is_err() {
                    terminate_own_group(group, expired(&scope));
                }
                event(&mut owners, 9, 1, group);
                terminate_own_group(group, "retired");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_deadlines_clip_waits_and_reject_the_boundary() {
        let mut scope = Scope::new(17, 43, 71, 10).unwrap();
        assert_eq!(scope.clip(59, 5), Ok(1));
        scope.execute(59).unwrap();
        assert_eq!(scope.clip(129, 5), Ok(1));
        assert!(scope.clip(130, 5).is_err());
        assert_eq!(scope.stopped_at, Some(130));
    }

    #[test]
    fn late_or_duplicate_transition_never_extends_authority() {
        let mut late = Scope::new(17, 43, 71, 10).unwrap();
        assert!(late.execute(60).is_err());
        assert!(late.clip(61, 1).is_err());
        let mut duplicate = Scope::new(17, 43, 71, 10).unwrap();
        duplicate.execute(40).unwrap();
        assert!(duplicate.execute(41).is_err());
        assert!(duplicate.clip(42, 1).is_err());
    }

    #[test]
    fn failure_grace_starts_at_first_stop_and_is_not_a_work_scope() {
        let mut scope = Scope::new(17, 43, 71, 10).unwrap();
        scope.stop(29);
        scope.stop(35);
        assert_eq!(scope.stopped_at, Some(29));
        assert!(scope.clip(30, 1).is_err());
        assert_eq!(scope.grace_remaining(38), 1);
        assert_eq!(scope.grace_remaining(39), 0);
        let mut delayed = Scope::new(17, 43, 71, 10).unwrap();
        delayed.stop(65);
        assert_eq!(delayed.grace_remaining(69), 1);
        assert_eq!(delayed.grace_remaining(70), 0);
    }

    #[test]
    fn configured_test_intervals_cannot_raise_proposed_limits() {
        assert!(Scope::new(0, 300_000, 600_000, 10_000).is_ok());
        assert!(Scope::new(0, 300_001, 600_000, 10_000).is_err());
        assert!(Scope::new(0, 300_000, 600_001, 10_000).is_err());
        assert!(Scope::new(0, 300_000, 600_000, 10_001).is_err());
        assert!(Scope::new(0, 0, 600_000, 10_000).is_err());
        assert!(Scope::new(u64::MAX, 1, 1, 1).is_err());
        assert_eq!(OWNER_LEASE_MS, 1_000);
    }

    #[cfg(target_os = "macos")]
    mod native {
        use super::*;
        use std::io::{Read, Write};
        use std::os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
            process::{CommandExt, ExitStatusExt},
        };
        use std::process::{Child, Command, Stdio};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        const ANCHOR_EXECUTION_MS: u64 = 60_000;
        const STOP_SLACK_MS: u64 = 10_000;

        struct Beat {
            beating: [bool; 2],
            before_previous_write: [u64; 2],
            before_last_write: [u64; 2],
            beats: [u32; 2],
            done: bool,
        }

        fn held_or_past(held: bool, deadline: u64) -> bool {
            held || monotonic_ms() >= deadline
        }

        struct Control {
            child: Child,
            owners: [UnixStream; 2],
            barrier: Option<UnixStream>,
            root: std::path::PathBuf,
            deadline: u64,
            beat: Arc<Mutex<Beat>>,
            heartbeat: Option<std::thread::JoinHandle<()>>,
        }
        impl Control {
            fn start(role: &str) -> Self {
                let start = monotonic_ms();
                let root = std::path::Path::new("/tmp")
                    .join(format!("sr-anchor-{}-{start}-{role}", std::process::id()));
                std::fs::create_dir(&root).unwrap();
                std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
                let barrier_listener = UnixListener::bind(root.join("barrier.sock")).unwrap();
                let tests_preparation_expiry =
                    matches!(role, "spawn-blocked-deadline" | "partial-transition");
                let preparation_ms = if tests_preparation_expiry {
                    10_000
                } else {
                    30_000
                };
                let paths = [root.join("supervisor.sock"), root.join("broker.sock")];
                let listeners = paths.each_ref().map(|p| UnixListener::bind(p).unwrap());
                let child = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        &format!(
                            "{}::native_anchor_process",
                            module_path!().split_once("::").unwrap().1
                        ),
                        "--ignored",
                        "--nocapture",
                    ])
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("ANCHOR_TEST_START", start.to_string())
                    .env("ANCHOR_TEST_PREPARATION", preparation_ms.to_string())
                    .env("ANCHOR_TEST_BARRIER", root.join("barrier.sock"))
                    .env("ANCHOR_TEST_ROLE", role)
                    .env("ANCHOR_TEST_SUPERVISOR", &paths[0])
                    .env("ANCHOR_TEST_BROKER", &paths[1])
                    .process_group(0)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(std::fs::File::create(root.join("anchor.log")).unwrap())
                    .spawn()
                    .unwrap();
                let owners = listeners.map(|l| {
                    l.set_nonblocking(true).unwrap();
                    let until = Instant::now() + Duration::from_secs(30);
                    let stream = loop {
                        match l.accept() {
                            Ok((s, _)) => break s,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && Instant::now() < until =>
                            {
                                std::thread::sleep(Duration::from_millis(5))
                            }
                            other => panic!("anchor did not register: {other:?}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(30)))
                        .unwrap();
                    stream
                        .set_write_timeout(Some(Duration::from_millis(100)))
                        .unwrap();
                    stream
                });
                let mut control = Self {
                    child,
                    owners,
                    barrier: None,
                    root,
                    deadline: start + preparation_ms,
                    beat: Arc::new(Mutex::new(Beat {
                        beating: [false; 2],
                        before_previous_write: [0; 2],
                        before_last_write: [0; 2],
                        beats: [0; 2],
                        done: false,
                    })),
                    heartbeat: None,
                };
                for owner in &mut control.owners {
                    let (event, pid) = Self::receive(owner);
                    assert_eq!((event, pid), (6, u64::from(control.child.id())));
                }
                if role.starts_with("spawn-blocked") {
                    barrier_listener.set_nonblocking(true).unwrap();
                    let stream = match barrier_listener.accept() {
                        Ok((stream, _)) => stream,
                        other => panic!(
                            "anchor announced itself before connecting its fault barrier: {other:?}"
                        ),
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(30)))
                        .unwrap();
                    control.barrier = Some(stream);
                }
                let started = monotonic_ms();
                for owner in &mut control.owners {
                    Self::send(owner, 5, control.deadline);
                }
                *control.beat.lock().unwrap() = Beat {
                    beating: [true; 2],
                    before_previous_write: [started; 2],
                    before_last_write: [started; 2],
                    beats: [0; 2],
                    done: false,
                };
                let streams = control.owners.each_ref().map(|o| o.try_clone().unwrap());
                let beat = control.beat.clone();
                control.heartbeat = Some(std::thread::spawn(move || loop {
                    {
                        let mut beat = beat.lock().unwrap();
                        if beat.done {
                            return;
                        }
                        for (owner, mut stream) in streams.iter().enumerate() {
                            if beat.beating[owner] {
                                let now = monotonic_ms();
                                // The test thread writes frames on this stream
                                // too. XNU sends a write below the socket's send
                                // low-water mark whole (sosend in
                                // bsd/kern/uipc_socket.c), so each frame stays whole.
                                if stream.write_all(&[1, 0, 0, 0, 0, 0, 0, 0, 0]).is_ok() {
                                    beat.before_previous_write[owner] =
                                        beat.before_last_write[owner];
                                    beat.before_last_write[owner] = now;
                                    beat.beats[owner] += 1;
                                } else {
                                    beat.beating[owner] = false;
                                }
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }));
                control
            }
            fn pause_heartbeats(&self, owner: usize) {
                let until = Instant::now() + Duration::from_secs(10);
                loop {
                    let mut beat = self.beat.lock().unwrap();
                    if beat.beats[owner] > 0 {
                        beat.beating[owner] = false;
                        return;
                    }
                    drop(beat);
                    assert!(Instant::now() < until, "owner {owner} never heartbeat");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            // The anchor stamps a frame with the clock read at the start of the
            // turn that reads it. That turn follows the previous frame's write.
            fn earliest_lease_stop(&self, owner: usize) -> u64 {
                self.beat.lock().unwrap().before_previous_write[owner] + OWNER_LEASE_MS
            }
            fn resume(&self, owner: usize) {
                self.beat.lock().unwrap().beating[owner] = true;
            }
            fn send(stream: &mut UnixStream, op: u8, value: u64) {
                stream
                    .write_all(&[&[op], value.to_le_bytes().as_slice()].concat())
                    .unwrap();
            }
            fn receive(stream: &mut UnixStream) -> (u8, u64) {
                let mut frame = [0; 9];
                stream.read_exact(&mut frame).unwrap();
                (frame[0], u64::from_le_bytes(frame[1..].try_into().unwrap()))
            }
            fn stop_cause(&self) -> String {
                recorded_stop_cause(&self.root.join("anchor.log"), "anchor")
            }
            fn wait_killed(&mut self) -> u64 {
                self.wait_killed_by(monotonic_ms() + 30_000)
            }
            fn wait_killed_by(&mut self, limit: u64) -> u64 {
                let seen_dead_at = loop {
                    let sampled = monotonic_ms();
                    if let Some(status) = self.child.try_wait().unwrap() {
                        assert_eq!(status.signal(), Some(9), "anchor status: {status}");
                        break monotonic_ms();
                    }
                    assert!(sampled < limit, "native anchor failed to terminate");
                    std::thread::sleep(Duration::from_millis(10));
                };
                let until = Instant::now() + Duration::from_secs(10);
                while !group_absent(self.child.id() as i32) {
                    assert!(Instant::now() < until, "execution group quiescence unknown");
                    std::thread::sleep(Duration::from_millis(10));
                }
                seen_dead_at
            }
        }

        impl Drop for Control {
            fn drop(&mut self) {
                self.beat.lock().unwrap_or_else(|e| e.into_inner()).done = true;
                if let Some(heartbeat) = self.heartbeat.take() {
                    let _ = heartbeat.join();
                }
                for owner in &self.owners {
                    let _ = owner.shutdown(std::net::Shutdown::Both);
                }
                if let Some(barrier) = self.barrier.take() {
                    let _ = barrier.shutdown(std::net::Shutdown::Both);
                }
                let until = Instant::now() + Duration::from_secs(2);
                while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if std::thread::panicking() {
                    if let Ok(log) = std::fs::read_to_string(self.root.join("anchor.log")) {
                        eprintln!("anchor log of {}:\n{log}", self.root.display());
                    }
                }
                for name in [
                    "supervisor.sock",
                    "broker.sock",
                    "barrier.sock",
                    "anchor.log",
                    "descendant.pid",
                    "descendant.blocked",
                    "descendant.fragment",
                    "descendant.pid.tmp",
                    "descendant.blocked.tmp",
                    "descendant.fragment.tmp",
                ] {
                    let _ = std::fs::remove_file(self.root.join(name));
                }
                let _ = std::fs::remove_dir(&self.root);
            }
        }

        #[test]
        #[ignore = "isolated native anchor subprocess entry"]
        fn native_anchor_process() {
            let owners = ["ANCHOR_TEST_SUPERVISOR", "ANCHOR_TEST_BROKER"]
                .map(|key| UnixStream::connect(std::env::var(key).unwrap()).unwrap());
            let role = std::env::var("ANCHOR_TEST_ROLE").unwrap();
            let mut payload = Command::new("/bin/sh");
            payload
                .args([
                    "-c",
                    match role.as_str() {
                        "clean" => "exit 0",
                        role if role.starts_with("spawn-blocked") => {
                            "echo admitted > \"$PID_FILE\"; exit 0"
                        }
                        "descendant" => "sleep 60 & echo $! > \"$PID_FILE\"; exit 0",
                        _ => "sleep 60",
                    },
                ])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env(
                    "PID_FILE",
                    std::path::Path::new(&std::env::var("ANCHOR_TEST_BARRIER").unwrap())
                        .with_file_name("descendant.pid"),
                );
            if role == "blocked-node" {
                // Fixed, disposable loopback payload; no Node options, HOME,
                // credentials, evaluator data or application configuration.
                payload = Command::new("/opt/homebrew/bin/node");
                payload.args(["-e", r#"
                    const fs = require('node:fs');
                    const net = require('node:net');
                    const publish = (file, data) => {
                        fs.writeFileSync(file + '.tmp', data);
                        fs.renameSync(file + '.tmp', file);
                    };
                    const server = net.createServer(socket => {
                        const expected = Buffer.from('GET /owned-mock-control HTTP/1.1\r\nHost: localhost\r\n\r\n');
                        let request = Buffer.alloc(0);
                        const receive = chunk => {
                            if (request.length + chunk.length > expected.length) process.exit(79);
                            request = Buffer.concat([request, chunk]);
                            if (request.length < expected.length) {
                                publish(process.env.PID_FILE.replace(/\.pid$/, '.fragment'), 'partial');
                                return;
                            }
                            if (!request.equals(expected)) process.exit(79);
                            socket.off('data', receive);
                            socket.write('HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nready', () => {
                                publish(process.env.PID_FILE.replace(/\.pid$/, '.blocked'), 'blocked');
                                while (true) {}
                            });
                        };
                        socket.on('data', receive);
                    });
                    server.listen(0, '127.0.0.1', () => publish(process.env.PID_FILE, String(server.address().port)));
                "#]).env_clear().env("PATH", "/usr/bin:/bin").env("PID_FILE",
                    std::path::Path::new(&std::env::var("ANCHOR_TEST_BARRIER").unwrap()).with_file_name("descendant.pid"));
            }
            if role.starts_with("spawn-blocked") && role != "spawn-blocked-no-barrier" {
                use std::os::fd::AsRawFd;
                let barrier =
                    UnixStream::connect(std::env::var("ANCHOR_TEST_BARRIER").unwrap()).unwrap();
                // Async-signal-safe fault barrier: Command::spawn cannot return
                // until this actual child pre-exec hook is released.
                unsafe {
                    payload.pre_exec(move || {
                        extern "C" {
                            fn read(fd: i32, data: *mut std::ffi::c_void, size: usize) -> isize;
                            fn write(fd: i32, data: *const std::ffi::c_void, size: usize) -> isize;
                        }
                        let fd = barrier.as_raw_fd();
                        let mut byte = 0_u8;
                        if write(fd, std::ptr::from_ref(&1_u8).cast(), 1) != 1
                            || read(fd, std::ptr::from_mut(&mut byte).cast(), 1) != 1
                            || byte != 1
                        {
                            return Err(std::io::Error::from_raw_os_error(22));
                        }
                        Ok(())
                    });
                }
            }
            let scope = Scope::new(
                std::env::var("ANCHOR_TEST_START").unwrap().parse().unwrap(),
                std::env::var("ANCHOR_TEST_PREPARATION")
                    .unwrap()
                    .parse()
                    .unwrap(),
                ANCHOR_EXECUTION_MS,
                1_000,
            )
            .unwrap();
            run_anchor(payload, owners, scope);
        }

        #[test]
        #[ignore = "isolated self-kill subprocess entry"]
        fn native_self_kill_process() {
            assert!(
                std::env::var_os("SELF_KILL_PROBE").is_some(),
                "run only by its parent test"
            );
            super::super::mac::sigkill_this_thread();
            eprintln!("ran on after its own SIGKILL");
            std::process::exit(78);
        }

        #[test]
        fn native_self_kill_ends_the_process_before_its_caller_runs_on() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    &format!(
                        "{}::native_self_kill_process",
                        module_path!().split_once("::").unwrap().1
                    ),
                    "--ignored",
                    "--nocapture",
                ])
                .env_clear()
                .env("SELF_KILL_PROBE", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .output()
                .unwrap();
            assert_eq!(output.status.signal(), Some(9), "status: {}", output.status);
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("ran on"),
                "the caller ran on after its own SIGKILL"
            );
        }

        #[test]
        fn native_deadline_survives_blocked_spawn_without_releasing_barrier() {
            let mut c = Control::start("spawn-blocked-deadline");
            let mut ready = [0];
            c.barrier.as_mut().unwrap().read_exact(&mut ready).unwrap();
            assert_eq!(ready, [1]);
            assert!(monotonic_ms() < c.deadline);
            c.wait_killed_by(c.deadline + STOP_SLACK_MS);
            assert_eq!(c.stop_cause(), "preparation deadline");
            assert!(
                !c.root.join("descendant.pid").exists(),
                "payload effects must stay behind the native startup gate"
            );
            assert!(
                c.barrier.as_mut().unwrap().write_all(&[1]).is_err(),
                "late release must have no surviving child reader"
            );
        }

        #[test]
        fn native_owner_loss_survives_blocked_spawn() {
            for owner in 0..2 {
                let mut c = Control::start(&format!("spawn-blocked-owner-{owner}"));
                let mut ready = [0];
                c.barrier.as_mut().unwrap().read_exact(&mut ready).unwrap();
                assert_eq!(ready, [1]);
                c.owners[owner].shutdown(std::net::Shutdown::Both).unwrap();
                c.wait_killed();
                assert_eq!(
                    c.stop_cause(),
                    "eof",
                    "EOF, not lease or preparation expiry, must stop the anchor"
                );
                assert!(!c.root.join("descendant.pid").exists());
            }
        }

        #[test]
        fn native_missing_fault_barrier_fails_bounded_startup() {
            let start = Instant::now();
            let result = std::panic::catch_unwind(|| Control::start("spawn-blocked-no-barrier"));
            let panic = match result {
                Err(panic) => panic,
                Ok(_) => panic!("missing barrier unexpectedly admitted startup"),
            };
            let reason = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("");
            assert!(
                reason.starts_with("anchor announced itself before connecting its fault barrier:"),
                "unexpected startup failure: {reason}"
            );
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "a missing barrier must fail startup, not hang it"
            );
        }

        #[test]
        fn native_startup_gate_positive_control_releases_one_payload() {
            let mut c = Control::start("spawn-blocked-positive");
            let mut ready = [0];
            c.barrier.as_mut().unwrap().read_exact(&mut ready).unwrap();
            assert_eq!(ready, [1]);
            assert!(!c.root.join("descendant.pid").exists());
            c.barrier.as_mut().unwrap().write_all(&[1]).unwrap();
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
                assert_eq!(Control::receive(owner), (8, 0));
                Control::send(owner, 3, 0);
            }
            assert_eq!(
                std::fs::read_to_string(c.root.join("descendant.pid")).unwrap(),
                "admitted\n"
            );
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner), (9, 1));
            }
            c.wait_killed();
            assert_eq!(c.stop_cause(), "retired");
        }

        #[test]
        fn native_anchor_stops_on_either_owner_loss_without_payload_progress() {
            for lost in 0..2 {
                let mut c = Control::start(if lost == 0 {
                    "lost-supervisor"
                } else {
                    "lost-broker"
                });
                for owner in &mut c.owners {
                    assert_eq!(Control::receive(owner).0, 7);
                }
                c.owners[lost].shutdown(std::net::Shutdown::Both).unwrap();
                c.wait_killed();
                assert_eq!(
                    c.stop_cause(),
                    "eof",
                    "owner loss, not its lease, stops the anchor"
                );
            }
        }

        #[test]
        fn native_anchor_only_retires_a_genuinely_empty_payload_group() {
            let mut c = Control::start("clean");
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
                assert_eq!(Control::receive(owner), (8, 0));
                Control::send(owner, 3, 0);
            }
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner), (9, 1));
            }
            c.wait_killed();
            assert_eq!(c.stop_cause(), "retired");
        }

        #[test]
        fn native_anchor_keeps_descendants_until_deadline_and_never_claims_retirement() {
            let mut c = Control::start("descendant");
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
                assert_eq!(Control::receive(owner), (8, 0));
            }
            let descendant: i32 = std::fs::read_to_string(c.root.join("descendant.pid"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            extern "C" {
                fn getpgid(pid: i32) -> i32;
            }
            assert_eq!(unsafe { getpgid(descendant) }, c.child.id() as i32);
            let deadline = monotonic_ms() + 1_000;
            for owner in &mut c.owners {
                Control::send(owner, 2, deadline);
                Control::send(owner, 3, 0);
            }
            let positive_until = monotonic_ms() + 150;
            while monotonic_ms() < positive_until {
                let anchor_alive = c.child.try_wait().unwrap().is_none();
                let descendant_held = unsafe { getpgid(descendant) } == c.child.id() as i32;
                assert!(
                    held_or_past(anchor_alive, deadline),
                    "unintended early anchor termination"
                );
                assert!(
                    held_or_past(descendant_held, deadline),
                    "descendant must still inhabit the registered group before deadline"
                );
                if !anchor_alive || !descendant_held {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let seen_dead_at = c.wait_killed_by(deadline + STOP_SLACK_MS);
            assert!(
                seen_dead_at >= deadline,
                "termination must follow the matched transition deadline"
            );
            assert_eq!(c.stop_cause(), "execution deadline");
            for owner in &mut c.owners {
                let mut remaining = Vec::new();
                let _ = owner.read_to_end(&mut remaining);
                assert!(
                    remaining.is_empty(),
                    "leaked descendant admitted normal retirement"
                );
            }
        }

        #[test]
        fn native_anchor_rejects_mismatched_duplicate_and_past_transitions() {
            for fault in ["mismatch", "duplicate", "past"] {
                let mut c = Control::start(fault);
                for owner in &mut c.owners {
                    assert_eq!(Control::receive(owner).0, 7);
                }
                let unreached_deadline = monotonic_ms() + 20_000;
                Control::send(
                    &mut c.owners[0],
                    2,
                    if fault == "past" {
                        monotonic_ms() - 1
                    } else {
                        unreached_deadline
                    },
                );
                let second = if fault == "mismatch" {
                    unreached_deadline + 1
                } else {
                    unreached_deadline
                };
                let sent = c.owners[1].write_all(&[&[2], second.to_le_bytes().as_slice()].concat());
                if fault != "past" {
                    sent.unwrap();
                }
                if fault == "duplicate" {
                    Control::send(&mut c.owners[0], 2, unreached_deadline);
                }
                c.wait_killed();
                assert_eq!(
                    c.stop_cause(),
                    if fault == "mismatch" {
                        "transition rejected"
                    } else {
                        "invalid frame"
                    },
                    "invalid transition must stop promptly, not merely time out"
                );
            }
        }

        #[test]
        fn native_fragmented_frame_and_single_retirement_do_not_end_clean_payload() {
            let mut c = Control::start("clean");
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
                assert_eq!(Control::receive(owner), (8, 0));
            }
            c.pause_heartbeats(0);
            c.owners[0].write_all(&[1, 0, 0]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            assert!(
                c.child.try_wait().unwrap().is_none(),
                "a fragmented frame must not end a clean payload"
            );
            c.owners[0].write_all(&[0; 6]).unwrap();
            c.resume(0);
            Control::send(&mut c.owners[0], 3, 0);
            std::thread::sleep(Duration::from_millis(40));
            assert!(
                c.child.try_wait().unwrap().is_none(),
                "one retirement is not joint authorization"
            );
            Control::send(&mut c.owners[1], 3, 0);
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner), (9, 1));
            }
            c.wait_killed();
            assert_eq!(c.stop_cause(), "retired");
        }

        #[test]
        fn native_eof_mid_frame_never_releases_another_effect() {
            let mut c = Control::start("partial-eof");
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
            }
            c.pause_heartbeats(0);
            c.owners[0].write_all(&[2, 0, 0]).unwrap();
            c.owners[0].shutdown(std::net::Shutdown::Write).unwrap();
            c.wait_killed();
            assert_eq!(
                c.stop_cause(),
                "eof",
                "a partial frame must never be applied"
            );
        }

        #[test]
        fn native_partial_transition_cannot_extend_preparation() {
            let mut c = Control::start("partial-transition");
            for owner in &mut c.owners {
                assert_eq!(Control::receive(owner).0, 7);
            }
            let execution_deadline = monotonic_ms() + ANCHOR_EXECUTION_MS - STOP_SLACK_MS;
            Control::send(&mut c.owners[0], 2, execution_deadline);
            let seen_dead_at = c.wait_killed_by(c.deadline + STOP_SLACK_MS);
            assert!(seen_dead_at >= c.deadline);
            assert_eq!(c.stop_cause(), "preparation deadline");
        }

        #[test]
        fn native_silent_owner_lease_expires_while_the_other_owner_is_active() {
            for silent in 0..2 {
                let mut c = Control::start("silent-owner");
                for owner in &mut c.owners {
                    assert_eq!(Control::receive(owner).0, 7);
                }
                c.pause_heartbeats(silent);
                let lease = c.earliest_lease_stop(silent);
                let seen_dead_at = c.wait_killed_by(lease + STOP_SLACK_MS);
                assert!(
                    seen_dead_at >= lease,
                    "unintended early termination is not lease enforcement"
                );
                assert_eq!(c.stop_cause(), "lease");
                let silence = recorded_silence(
                    &c.root.join("anchor.log"),
                    "anchor",
                    &format!("owner {silent}"),
                );
                assert!(
                    silence.is_some_and(|ms| ms >= OWNER_LEASE_MS),
                    "the lease record must show the silent owner's measured silence: {silence:?}"
                );
            }
        }

        #[test]
        fn native_execution_deadline_stops_blocked_node_after_observed_loopback_wire() {
            let mut c = Control::start("blocked-node");
            let mut payload_id = 0;
            for owner in &mut c.owners {
                let (event, pid) = Control::receive(owner);
                assert_eq!(event, 7);
                if payload_id != 0 {
                    assert_eq!(payload_id, pid);
                }
                payload_id = pid;
            }
            extern "C" {
                fn getpgid(pid: i32) -> i32;
            }
            assert_eq!(unsafe { getpgid(payload_id as i32) }, c.child.id() as i32);
            let until = Instant::now() + Duration::from_secs(20);
            let port_file = c.root.join("descendant.pid");
            while !port_file.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                port_file.exists(),
                "Node must positively open the loopback listener"
            );
            let port: u16 = std::fs::read_to_string(&port_file)
                .unwrap()
                .parse()
                .unwrap();
            let mut wire = std::net::TcpStream::connect_timeout(
                &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                Duration::from_secs(10),
            )
            .unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            wire.write_all(b"GET /owned-mock-control HTTP/1.1\r\n")
                .unwrap();
            let fragment = port_file.with_extension("fragment");
            let until = Instant::now() + Duration::from_secs(10);
            while !fragment.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                std::fs::read_to_string(fragment).unwrap(),
                "partial",
                "the fixture must observe, not assume away, a fragmented TCP request"
            );
            wire.write_all(b"Host: localhost\r\n\r\n").unwrap();
            let response = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nready";
            let mut bytes = vec![0; response.len()];
            wire.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, response);
            let blocked = port_file.with_extension("blocked");
            let until = Instant::now() + Duration::from_secs(10);
            while !blocked.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(std::fs::read_to_string(blocked).unwrap(), "blocked");
            let deadline = monotonic_ms() + 1_000;
            for owner in &mut c.owners {
                Control::send(owner, 2, deadline);
            }
            let positive_until = monotonic_ms() + 100;
            while monotonic_ms() < positive_until {
                let alive = c.child.try_wait().unwrap().is_none();
                assert!(
                    held_or_past(alive, deadline),
                    "the blocked payload must survive until the deadline"
                );
                if !alive {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let seen_dead_at = c.wait_killed_by(deadline + STOP_SLACK_MS);
            assert!(seen_dead_at >= deadline);
            assert_eq!(c.stop_cause(), "execution deadline");
            eprintln!("blocked Node payload={payload_id} anchor/group={} observed HTTP 200 ready before absolute deadline={deadline}; SIGKILL, reaped anchor and ESRCH confirmed", c.child.id());
        }
    }
}
