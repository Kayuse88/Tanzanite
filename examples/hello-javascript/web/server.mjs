import { createServer } from 'node:http';

const port = Number(process.env.PORT);
if (!Number.isInteger(port) || port < 1 || port > 65535) {
  throw new Error('PORT must contain the TCP port assigned by the AppHost');
}

const server = createServer((request, response) => {
  const path = request.url.split('?', 1)[0];
  console.log(`${request.method} ${path}`);
  const isGreeting = request.method === 'GET' && path === '/';
  response.writeHead(isGreeting ? 200 : 404, { 'Content-Type': 'text/plain; charset=utf-8' });
  response.end(isGreeting ? 'Hello from JavaScript!\n' : 'Not found\n');
});

server.listen(port, '127.0.0.1');
