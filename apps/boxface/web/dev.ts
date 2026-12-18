// A development server: the app, rebuilt as it changes, and the API proxied to a Boxface server.
//
//   BOXFACE_SOCKET=/run/boxface/api.sock bun run dev   # the server's Unix socket
//   BOXFACE_URL=http://127.0.0.1:8080 bun run dev      # or its URL, such as a tunnel's
//
// The server judges each request as it would the built app's, so the caller is whoever the socket
// or the URL's listener says.

import app from "./index.html";

const socket = process.env.BOXFACE_SOCKET;
const url = process.env.BOXFACE_URL;
if (!socket && !url) {
  console.error("set BOXFACE_SOCKET or BOXFACE_URL");
  process.exit(1);
}

async function proxy(request: Request): Promise<Response> {
  const { pathname, search } = new URL(request.url);
  const target = new URL(pathname + search, url ?? "http://boxface");
  const init: RequestInit & { unix?: string } = {
    method: request.method,
    headers: request.headers,
    body: request.body,
    redirect: "manual",
  };
  if (socket) init.unix = socket;
  return fetch(target, init);
}

const server = Bun.serve({
  port: Number(process.env.PORT ?? 3000),
  hostname: "127.0.0.1",
  development: true,
  routes: {
    "/v1/*": proxy,
    "/*": app,
  },
});
console.log(`Boxface's web app at ${server.url}`);
