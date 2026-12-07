import os
from wsgiref.simple_server import WSGIRequestHandler, make_server


def application(environ, start_response):
    if environ["REQUEST_METHOD"] == "GET" and environ["PATH_INFO"] == "/":
        status, body = "200 OK", b"Hello from Python!\n"
    else:
        status, body = "404 Not Found", b"Not found\n"
    start_response(status, [
        ("Content-Type", "text/plain; charset=utf-8"),
        ("Content-Length", str(len(body))),
    ])
    return [] if environ["REQUEST_METHOD"] == "HEAD" else [body]


class RequestHandler(WSGIRequestHandler):
    def log_request(self, code="-", size="-"):
        print(f"{self.command} {self.path}")


if __name__ == "__main__":
    port = int(os.environ["PORT"])
    with make_server("127.0.0.1", port, application, handler_class=RequestHandler) as server:
        server.serve_forever()
