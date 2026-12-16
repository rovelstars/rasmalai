"use strict";
const http = require("node:http");

const port = Number(process.env.PORT || "8080");
const plaintext = "Hello, World!";
const json = '{"message":"Hello, World!"}';

const server = http.createServer((req, res) => {
  if (req.url === "/plaintext") {
    res.writeHead(200, { "Content-Type": "text/plain", "Content-Length": Buffer.byteLength(plaintext) });
    res.end(plaintext);
  } else if (req.url === "/json") {
    res.writeHead(200, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(json) });
    res.end(json);
  } else {
    res.writeHead(404, { "Content-Length": 0 });
    res.end();
  }
});
server.keepAliveTimeout = 120000;
server.headersTimeout = 120000;
server.requestTimeout = 120000;
server.listen(port, "127.0.0.1");
