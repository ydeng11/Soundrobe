import http from "node:http";
import type { AddressInfo } from "node:net";

export interface Recording {
  method: string;
  path: string;
  body: unknown;
  schema?: string;
  album?: string;
  ignoreQuery?: boolean;
}

/** This server has no upstream client or forwarding path. Missing means failure. */
export async function startReplay(recordings: Recording[]) {
  const requests: string[] = [];
  const unexpected: string[] = [];
  const packets: Record<string, unknown>[] = [];
  const server = http.createServer(async (request, response) => {
    const url = new URL(request.url ?? "/", "http://replay.invalid");
    const key = `${request.method} ${url.pathname}${url.search}`;
    requests.push(key);
    let envelope: any = {}, packet: any = {};
    try {
      const chunks: Buffer[] = [];
      let bytes = 0;
      for await (const chunk of request) {
        bytes += chunk.length;
        if (bytes > 1024 * 1024) throw new Error("oversized replay request");
        chunks.push(chunk);
      }
      if (chunks.length) {
        envelope = JSON.parse(Buffer.concat(chunks).toString("utf8"));
        packet = JSON.parse(envelope.messages?.[1]?.content ?? "{}");
      }
    } catch {
      unexpected.push(`${key} invalid body`);
      response.writeHead(502).end();
      return;
    }
    const schema = envelope.response_format?.json_schema?.name;
    if (schema) packets.push({schema, album: packet.album, localReleaseContext: packet.localReleaseContext,
      groups: packet.groups, fieldTasks: packet.fieldTasks});
    const match = recordings.find(row => row.method === request.method
      && row.path === (row.ignoreQuery ? url.pathname : url.pathname + url.search)
      && (row.schema === undefined || row.schema === schema)
      && (row.album === undefined || row.album === packet.album));
    if (!match) unexpected.push(schema ? `${key} schema=${schema} album=${packet.album ?? ""}` : key);
    response.writeHead(match ? 200 : 502, {"content-type": "application/json"});
    response.end(JSON.stringify(match?.body ?? {error: "unexpected_replay_request"}));
  });
  server.on("connect", (request, socket) => {
    // HTTPS tunnels are never opened, even for a literal IP or redirect.
    const key = `CONNECT ${request.url}`;
    requests.push(key);
    unexpected.push(key);
    socket.end("HTTP/1.1 502 Unexpected replay request\r\nConnection: close\r\n\r\n");
  });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    requests,
    packets,
    unexpected,
    close: () => new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve())),
  };
}
