import { createCloudHandler } from "../src/cloud.mjs";

const handler = createCloudHandler();

export default function vercelHandler(req, res) {
  return handler(req, res);
}
