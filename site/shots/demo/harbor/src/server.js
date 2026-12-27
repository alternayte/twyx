import { createServer } from "node:http";

const port = Number(process.env.TWYX_PORT ?? 8080);

createServer((request, response) => {
  response.end("harbor\n");
}).listen(port, () => {
  console.log(`harbor listens on http://localhost:${port}`);
});
