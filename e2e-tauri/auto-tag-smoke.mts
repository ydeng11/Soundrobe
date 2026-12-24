import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn, execFileSync } from "node:child_process";
import { startReplay, type Recording } from "./auto-tag-replay.ts";

assert.equal(process.platform, "darwin", "This bounded smoke requires the macOS non-loopback network sandbox; never run unguarded");
const binary = path.resolve(process.env.SOUNDROBE_E2E_BINARY ?? "desktop/src-tauri/target/debug/soundrobe");
fs.accessSync(binary, fs.constants.X_OK);
const started = Date.now();
const root = fs.mkdtempSync(path.join(os.tmpdir(), "soundrobe-autotag-smoke-"));
const manifest = JSON.parse(execFileSync("python3", ["e2e-tauri/auto-tag-media.py", "prepare", root], {encoding:"utf8"}));
const home = path.join(root, "home");
const profile = path.join(home, ".soundrobe");
fs.mkdirSync(profile, {recursive:true});
const empty = {count:0, artists:[], recordings:[], releases:[], results:[], pagination:{pages:0}};
const response = (answer: unknown) => ({id:"local-replay", model:"scripted/album-first", usage:{prompt_tokens:1,completion_tokens:1}, choices:[{message:{content:JSON.stringify(answer)},finish_reason:"stop"}]});
const base = {candidate:null,selectionReason:null,genre:null,year:null,discOrder:[],trackGenres:[],trackYears:[],albumCredit:null};
const recordings: Recording[] = [
  ...["/mb/artist","/mb/artist/","/mb/release","/mb/release/","/mb/recording","/mb/recording/","/dg/database/search"].map(route => ({method:"GET",path:route,ignoreQuery:true,body:empty})),
  ...["AlbumFirstYearDiscovery","AlbumFirstGenreDiscovery"].map(schema => ({method:"POST",path:"/v1/chat/completions",schema,body:response({leads:[]})})),
];
recordings.push({method:"GET",path:"/mb/artist/33333333-3333-4333-8333-000000000001",ignoreQuery:true,body:{id:"33333333-3333-4333-8333-000000000001",name:"Solo",genres:[]}});
const credit = (names: string[]) => names.map((name,index) => ({name,joinphrase:index+1<names.length?" & ":"",artist:{id:`33333333-3333-4333-8333-${String(index+1).padStart(12,"0")}`,name}}));
for (const [index, album] of manifest.albums.entries()) {
  const choice = index===0 ? {...base,candidate:0,genre:null,
    selectionReason:"Retained synthetic catalogue fixture: complete matching roster",
    suggestions:[1,2].map(track => ({track, field:"genre", value:"Rock", confidence:0.55,
      explanation:"The fixture gives no corroborating track-level genre."})),
  } : {...base,
    candidate:index===4?0:null, selectionReason:index===4?"Deliberately invalid missing-guest candidate; native credit guard must reject it":null,
    trackYears:album.tracks.map((_:unknown, track:number) => ({track, year:"2004", interpretation:"recording-first-release",ref:null,
      basis:"Discogs release 256205 (2004) includes Naughty Girl (Instrumental) with matching title and duration; earliest documented compatible recording."}))};
  recordings.push({method:"POST",path:"/v1/chat/completions",schema:"AlbumFirstFallback",album:album.name,body:response(choice)});
  if (index===0 || index===4) {
    const id = index===0 ? "11111111-1111-4111-8111-111111111111" : "22222222-2222-4222-8222-222222222222";
    recordings.push({method:"GET",path:`/mb/release/${id}`,ignoreQuery:true,body:{id,title:album.name,date:"2007-01-01","artist-credit":credit(["Solo"]),
      genres:[{name:"Rock",count:10}],media:[{position:1,"track-count":album.tracks.length,tracks:(index===4?[...album.tracks].reverse():album.tracks).map((track:any,n:number)=>({id:`44444444-4444-4444-8444-${String(n+1).padStart(12,"0")}`,
        position:n+1,number:String(n+1),title:track.before.tags.title[0],length:4000,"artist-credit":credit(index===4?["Solo","Guest"]:["Solo"]),
        recording:{id:`55555555-5555-4555-8555-${String(index*10+n+1).padStart(12,"0")}`,title:track.before.tags.title[0],length:4000,"artist-credit":credit(index===4?["Solo","Guest"]:["Solo"])}}))}]}});
  }
}
const replay = await startReplay(recordings);
fs.writeFileSync(path.join(profile,"config.yaml"), "remote_lookup_enabled: true\ndiscogs_enabled: false\nlyrics_download_enabled: false\nalbum_first_fallback: true\n");
const sandbox = path.join(root,"network.sb");
fs.writeFileSync(sandbox,'(version 1)\n(allow default)\n(deny network-outbound)\n(allow network-outbound (remote ip "localhost:*"))\n');
const wrapper = path.join(root,"soundrobe-sandbox");
const quote = (s:string) => `'${s.replaceAll("'", "'\\''")}'`;
fs.writeFileSync(wrapper, `#!/bin/sh\nexec /usr/bin/sandbox-exec -f ${quote(sandbox)} ${quote(binary)} "$@"\n`, {mode:0o700});
const env = {...process.env, HOME:home, USERPROFILE:home, XDG_CONFIG_HOME:path.join(home,".config"), XDG_CACHE_HOME:path.join(home,".cache"),
  SOUNDROBE_E2E_LIBRARY_PATH:manifest.library, SOUNDROBE_E2E_PROVIDER_BASE:replay.url, SOUNDROBE_SMOKE_BINARY:wrapper,
  SOUNDROBE_SMOKE_MANIFEST:path.join(root,"manifest.json"), LLM_API_KEY:"offline-replay-only", LLM_MODEL:"scripted/album-first", LLM_PROVIDER:"openai", LLM_BASE_URL:`${replay.url}/v1`,
  AUTO_TAG_REMOTE_LOOKUP:"true",AUTO_TAG_DISCOGS_ENABLED:"false",AUTO_TAG_ACOUSTID_ENABLED:"false", AUTO_TAG_LYRICS_DOWNLOAD_ENABLED:"false",
  HTTP_PROXY:replay.url, HTTPS_PROXY:replay.url, ALL_PROXY:replay.url, NO_PROXY:"127.0.0.1,localhost"};
let code: number|null = null;
let passed = false;
try {
// A preflight must prove the guard is active before the desktop can start.
const probe = spawn("/usr/bin/sandbox-exec",["-f",sandbox,"/usr/bin/curl","--noproxy","*","--connect-timeout","2","-sS","-v","http://192.0.2.1/"],{env});
let probeError = "";
probe.stderr.on("data", data => { probeError += data.toString(); });
const probeCode = await new Promise<number|null>(resolve=>probe.once("exit",resolve));
assert.equal(probeCode,7,"guard probe must fail to connect");
assert.match(probeError,/Operation not permitted/,"guard must reject the connection, not merely time out");
execFileSync(wrapper,["--nominate-library",manifest.library],{env,stdio:"inherit"});
  code = await new Promise<number|null>((resolve,reject)=>{
    const child = spawn(path.resolve("node_modules/.bin/wdio"),["run","wdio.auto-tag.conf.ts"],{env,stdio:"inherit",detached:true});
    const timer = setTimeout(()=>{ process.kill(-child.pid!,"SIGKILL"); reject(new Error("10-minute bounded smoke deadline exceeded")); },600_000);
    child.once("error",error=>{clearTimeout(timer);reject(error);});
    child.once("exit",result=>{clearTimeout(timer);resolve(result);});
  });
  assert.equal(code,0,"WDIO failed");
  assert.deepEqual(replay.unexpected,[],"unexpected requests fail this smoke");
  const gb = replay.packets.filter(row=>row.schema==="AlbumFirstFallback" && row.album==="Sessions (Night Remix)");
  assert.ok(gb.length>=2,"both passes must consume the GB18030 context");
  for (const packet of gb) {
    assert.deepEqual(packet.localReleaseContext,{album:"Sessions (Night Remix)",artist:"Solo",date:"2021-04-07",scope:"unverified_local_note_date_claim"});
    const tracks = (packet.groups as any[]).flatMap(group=>group.tracks);
    assert.deepEqual(tracks.map(track=>[track.track,track.title]),[[0,"Target (Night Remix)"]]);
  }
  assert.equal(JSON.parse(fs.readFileSync(path.join(root,"readback.json"),"utf8")).length,20,"all ten tracks require first and repeat readback");
  passed = true;
} finally {
  await replay.close();
  const result = {root,passed,wdioExitCode:code,elapsedMs:Date.now()-started,tracks:10,albums:5,fullRunAllowed:false,syntheticAudio:true,requests:replay.requests,unexpected:replay.unexpected,packets:replay.packets};
  fs.writeFileSync(path.join(root,"result.json"),JSON.stringify(result,null,2));
  console.log(`Bounded replay receipt: ${root}/result.json`);
}
