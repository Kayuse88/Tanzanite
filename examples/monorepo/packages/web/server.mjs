import { readFile } from "node:fs/promises";
import { createServer } from "node:http";

const message = await readFile("dist/message.txt", "utf8");
const api = new URL(process.env.services__api__http__0);

createServer(async (_request, response) => {
  try {
    const upstream = await fetch(api);
    if (!upstream.ok) throw new Error(`API returned ${upstream.status}`);
    response.writeHead(200, { "content-type": "text/plain; charset=utf-8" });
    response.end(`${message}: ${await upstream.text()}\n`);
  } catch (error) {
    console.error(error);
    response.writeHead(502).end("API unavailable\n");
  }
}).listen(Number(process.env.PORT), "127.0.0.1");
