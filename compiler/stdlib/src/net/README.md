# @std/net

`@std/net` provides TCP sockets, TLS client sessions, and DNS lookups.
Use it when you speak a byte protocol yourself, instead of letting
`@std/web`'s `fetch()` do HTTP for you.

```rnx
import { TcpListener, TcpStream } from "@std/net";

let listener = TcpListener.bind("127.0.0.1", 0);
println!(listener.port() > 0);

let client: TcpStream = await TcpStream.connect("127.0.0.1", listener.port());
let server: TcpStream = await listener.accept();

println!(await client.write([104, 105]));
println!(await server.read(2));

client.close();
server.close();
listener.close();
```

Read the [overview](/docs/@std/net/overview) or open the [API reference](/docs/@std/net/api).
