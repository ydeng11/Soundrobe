import { describeStateNotice, useStateNotices } from "../../../src/state/useStateNotices";

/** State files the desktop app uses that it could not. */
export function StateNoticeBanner() {
  const notices = useStateNotices();
  return (
    <>
      {notices.map((notice) => {
        const { title, body } = describeStateNotice(notice);
        return (
          <div
            key={notice.file}
            role="status"
            className="px-4 py-2 border-b border-red-200 bg-red-50 text-sm text-red-700 break-words"
          >
            <strong>{title}</strong> {body}
          </div>
        );
      })}
    </>
  );
}
