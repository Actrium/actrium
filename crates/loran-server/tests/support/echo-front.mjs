// Drive the published Keel Guest's Send button. The Rust host runs the
// outbound RPC against the selected WASM package and returns the reply.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createInterface } from "node:readline";
import { runInNewContext } from "node:vm";

const require = createRequire(new URL("../../../../packages/keel/package.json", import.meta.url));
const React = require("react");
const { create, act } = require("react-test-renderer");
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
// A Guest that stops issuing the call must not leave the host waiting on stdout.
setTimeout(() => { throw Error("Echo Front timed out"); }, 30_000).unref();
const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const guest = Buffer.from((await lines.next()).value, "base64").toString();
const context = {
  React,
  ReactJSXRuntime: require("react/jsx-runtime"),
  module: { exports: {} },
  KeelGuest: {
    View: "View", Text: "Text", Button: "Button", TextInput: "TextInput",
    createUtf8Encoder: () => (text) => new TextEncoder().encode(text),
    createUtf8Decoder: () => (bytes) => new TextDecoder().decode(bytes),
    encodeBase64: (bytes) => Buffer.from(bytes).toString("base64"),
    decodeBase64: (text) => Buffer.from(text, "base64"),
  },
  __keel_importHostModule(id) {
    const [module, hex] = id.split("/");
    assert.equal(module, "host:service");
    const route = Buffer.from(hex, "hex").toString();
    return {
      async call({ payloadBase64 }) {
        console.log(JSON.stringify({ route, payloadBase64 }));
        return { payloadBase64: (await lines.next()).value };
      },
    };
  },
};
runInNewContext(guest, context);
let app;
await act(() => { app = create(React.createElement(context.__keel.guest)); });
await act(async () => { await app.root.findByType("Button").props.onPress(); });
assert(app.root.findAllByType("Text").some((node) => node.props.children === "Echo: Hello"));
