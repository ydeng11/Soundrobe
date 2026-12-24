// @vitest-environment node
import { describe, expect, it } from "vitest";
import { startReplay } from "../e2e-tauri/auto-tag-replay";

describe("auto-tag smoke replay never reaches upstream", () => {
  it("fails a missing fixture and retains the unexpected request", async () => {
    const replay = await startReplay([]);
    try {
      const response = await fetch(`${replay.url}/not-recorded`);
      expect(response.status).toBe(502);
      expect(replay.unexpected).toEqual(["GET /not-recorded"]);
    } finally { await replay.close(); }
  });
  it("returns only the exact method and path recording", async () => {
    const replay = await startReplay([{method: "GET", path: "/mb/release/known", body: {id: "known"}}]);
    try {
      expect(await (await fetch(`${replay.url}/mb/release/known`)).json()).toEqual({id: "known"});
      expect((await fetch(`${replay.url}/mb/release/other`)).status).toBe(502);
      expect(replay.requests).toHaveLength(2);
    } finally { await replay.close(); }
  });
});

describe("recorded model responses remain scoped to their packet", () => {
  it("rejects a different album instead of sharing another album's answer", async () => {
    const replay = await startReplay([{method: "POST", path: "/v1/chat/completions", schema: "AlbumFirstFallback", album: "Known", body: {ok: true}}]);
    const request = (album: string) => fetch(`${replay.url}/v1/chat/completions`, {method: "POST", headers: {"content-type":"application/json"}, body: JSON.stringify({response_format:{json_schema:{name:"AlbumFirstFallback"}},messages:[{}, {content:JSON.stringify({album})}]})});
    try {
      expect((await request("Known")).status).toBe(200);
      expect((await request("Other")).status).toBe(502);
    } finally { await replay.close(); }
  });
});

describe("replay proxy tunnels", () => {
  it("rejects CONNECT without opening any destination connection", async () => {
    const {createConnection} = await import("node:net");
    const replay = await startReplay([]);
    try {
      const reply = await new Promise<string>((resolve, reject) => {
        const socket = createConnection({host:"127.0.0.1", port:Number(new URL(replay.url).port)});
        let body = "";
        socket.once("connect", () => socket.write("CONNECT 192.0.2.1:443 HTTP/1.1\r\nHost: 192.0.2.1:443\r\n\r\n"));
        socket.on("data", chunk => { body += chunk.toString(); });
        socket.once("end", () => resolve(body));
        socket.once("error", reject);
      });
      expect(reply).toContain("502 Unexpected replay request");
      expect(replay.unexpected).toEqual(["CONNECT 192.0.2.1:443"]);
    } finally { await replay.close(); }
  });
});
