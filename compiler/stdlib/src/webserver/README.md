# @std/webserver

Serve HTTP/1.1 with @std/webserver: parse wire bytes into a core
`Request`, call one handler that branches on the method and path
itself, and frame the core `Response` it returns. Routing and
response helpers are not in this package.

```rnx
import { Headers, Request, Response } from "@std/web";

async fn app(req: Request): Promise<Response> {
    if req.method == "POST" && req.url.pathname() == "/echo" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), req.body);
    }
    if req.url.pathname() == "/ping" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let ping: Response = await app(new Request("GET", "/ping"));
println!(ping.status, ping.text());

let echo: Response = await app(new Request("POST", "/echo", null, "hello"));
println!(echo.status, echo.text());

let missing: Response = await app(new Request("GET", "/nope"));
println!(missing.status);
```

Save it as `main.rnx` and run `rnx run main.rnx`. The program
prints:

```text
200 pong
200 hello
404
```

To serve a real socket, call `Server.listen("127.0.0.1", 0)`, pass
the handler to `serve(handler)`, and read `server.port()`. A project
that calls `Server.listen` needs the `net` capability. Importing
this package opens no socket.

Read the [overview](/docs/@std/webserver/overview) next, or open
the [API reference](/docs/@std/webserver/api).
