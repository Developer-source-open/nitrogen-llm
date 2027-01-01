import http from "node:http";

import { createCloudHandler, VERSION } from "./src/cloud.mjs";

const port = Number(process.env.NITROGEN_CLOUD_PORT || process.env.PORT) || 8787;
const host = process.env.HOST || "127.0.0.1";
const handler = createCloudHandler();
const server = http.createServer((req, res) => {
  handler(req, res).catch((error) => {
    console.error("nitrogen-cloud request failed:", error?.message || error);
    if (!res.headersSent) {
      res.statusCode = 500;
      res.setHeader("content-type", "application/json; charset=utf-8");
      res.end(JSON.stringify({ error: { message: "Internal server error.", type: "server_error" } }));
    } else if (!res.writableEnded) {
      res.end();
    }
  });
});

server.listen(port, host, () => {
  console.log(`Nitrogen Cloud ${VERSION} listening on http://${host}:${port}`);
});

for (const signal of ["SIGINT", "SIGTERM"]) {
  process.on(signal, () => server.close(() => process.exit(0)));
}
