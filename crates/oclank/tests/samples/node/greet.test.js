const assert = require("node:assert");
const http = require("node:http");
const test = require("node:test");
const { hello } = require("greeting");

test("greets through its dependency", () => {
  assert.strictEqual(hello("you"), "hello, you");
});

test("serves on localhost", { skip: process.platform !== "linux" }, async () => {
  const server = http.createServer((_, response) => response.end("pong"));
  await new Promise((listening) => server.listen(0, "127.0.0.1", listening));
  const response = await fetch(`http://127.0.0.1:${server.address().port}/`);
  assert.strictEqual(await response.text(), "pong");
  server.close();
});
