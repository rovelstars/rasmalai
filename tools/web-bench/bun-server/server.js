const port = Number(process.env.PORT || "8080");
const plaintext = "Hello, World!";
const json = '{"message":"Hello, World!"}';

Bun.serve({
  port,
  hostname: "127.0.0.1",
  idleTimeout: 120,
  fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/plaintext") {
      return new Response(plaintext, {
        status: 200,
        headers: { "Content-Type": "text/plain", "Content-Length": String(Buffer.byteLength(plaintext)) },
      });
    }
    if (url.pathname === "/json") {
      return new Response(json, {
        status: 200,
        headers: { "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(json)) },
      });
    }
    return new Response("", { status: 404, headers: { "Content-Length": "0" } });
  },
});
