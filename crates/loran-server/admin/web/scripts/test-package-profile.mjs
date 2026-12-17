// Run with Node 22.18+ from admin/web.
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { verifyPackageProfile } from "../src/lib/package-profile.ts";

const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
const key_id = "actr-pub-" + createHash("sha256").update(raw).digest("hex").slice(0, 16);
const trusted = { key_id, public_key: raw.toString("base64") };
const digest = "a".repeat(64);
const type = "publisher.example/echo@1.0.0";
const runtime = "actr.component/1";
// Pre-sort the keys independently of the application's canonicalizer.
const payload = {
  fields: [{ input: "password", name: "credential", required: true, type: "string" }],
  kind: "actr.package.profile",
  manifest_sha256: "b".repeat(64),
  package: { actr_type: type, sha256: digest, workload_profile: runtime },
  schema_version: 1,
};
function signed(document = payload) {
  const value = sign(null, Buffer.from(JSON.stringify(document)), privateKey).toString("base64url");
  return { signature: { algorithm: "ed25519", key_id, value }, ...document };
}
const profile = signed();
const check = (doc, key = trusted) => verifyPackageProfile(doc, digest, type, runtime, key);
assert.deepEqual(await check(profile), payload.fields);
assert.deepEqual(await check(signed({ ...payload, fields: [] })), []);
for (const fields of [[null], [...payload.fields, ...payload.fields], [{ ...payload.fields[0], input: "file" }]]) {
  await assert.rejects(check(signed({ ...payload, fields })), /field definitions/);
}
await assert.rejects(check({ ...profile, schema_version: 99 }), /selected release/);
await assert.rejects(check({ ...profile, fields: [] }), /signature/);
await assert.rejects(check(profile, { ...trusted, public_key: Buffer.alloc(32).toString("base64") }), /ID mismatch/);
await assert.rejects(verifyPackageProfile(profile, "f".repeat(64), type, runtime, trusted), /selected release/);
await assert.rejects(verifyPackageProfile(profile, digest, type, "actr.native/1", trusted), /selected release/);
