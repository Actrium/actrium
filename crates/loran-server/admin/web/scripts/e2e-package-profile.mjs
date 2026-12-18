// Run from admin/web with the same Playwright environment as e2e-apps.mjs.
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { createServer as httpServer } from "node:http";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const { publicKey, privateKey } = generateKeyPairSync("ed25519");
const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
const key_id = "actr-pub-" + createHash("sha256").update(raw).digest("hex").slice(0, 16);
const type = "publisher.example/echo@1.0.0";
const runtime = "actr.component/1";
const sha256 = "a".repeat(64);
const legacy = "b".repeat(64);
const profile_href = `/actr/publisher/v1/packages/${sha256}/profile`;
const keyPath = `/registry/publishers/publisher.example/verifying-key?key_id=${key_id}`;
const publisher = "fca83358-e321-46db-aec7-d0c64451901b";
const external = `/admin/api/services/asp/package-profile?service_digest=${sha256}&publisher_id=${publisher}`;
const routes = new Map([
  ["/admin/api/services/asp", { status: "configured", url: "https://asp.example/" }],
  ["/admin/api/capabilities", { realm_writes_enabled: true }],
  ["/admin/api/asp-management/dashboard", { services: [], publishers: [{ id: publisher, name: "External" }] }],
  ["/admin/api/services/asp/inventory", { prepared_services: [], pools: [
    { id: "pool", name: "Online", online: true, enabled: true, profiles: [runtime],
      available: { cpu_millis: 4000, memory_bytes: 8 * 1024 ** 3, storage_bytes: 4 * 1024 ** 3 } },
  ] }],
  ["/admin/api/services/asp/published", [
    { actr_type: type, runtime, sha256, profile_href, signing_key_id: key_id },
    { actr_type: type, runtime, sha256: legacy },
  ]],
  [`/admin/api/asp-management/publishers/${publisher}/packages`, [
    { type, profile: runtime, sha256, profile_href, signing_key_id: key_id },
    { type, profile: runtime, sha256: legacy, signing_key_id: key_id },
  ]],
  [keyPath, { key_id, public_key: raw.toString("base64") }],
]);
function profile(fields) {
  // These keys are already in canonical order.
  const payload = {
    fields, kind: "actr.package.profile", manifest_sha256: "c".repeat(64),
    package: { actr_type: type, sha256, workload_profile: runtime }, schema_version: 1,
  };
  const value = sign(null, Buffer.from(JSON.stringify(payload)), privateKey).toString("base64url");
  return { ...payload, signature: { algorithm: "ed25519", key_id, value } };
}
routes.set(profile_href, profile([{ input: "text", name: "model", required: true, type: "string" }]));
routes.set(external, profile([]));
const seen = [];
const backend = httpServer((req, res) => {
  seen.push({ path: req.url, headers: req.headers });
  res.writeHead(200, { "Content-Type": "application/json" });
  res.end(JSON.stringify(routes.get(req.url) ?? {}));
});
await new Promise((resolve) => backend.listen(0, "127.0.0.1", resolve));
let vite, browser;
try {
  vite = await createServer({
    server: { host: "127.0.0.1", port: 0 },
    plugins: [{
      name: "test-loran-backend",
      configResolved({ server }) {
        // Keep the real proxy paths and rewrites. Only replace the backend origin.
        for (const [prefix, target] of Object.entries(server.proxy)) {
          if (target === "http://localhost:80") server.proxy[prefix] = "http://127.0.0.1:" + backend.address().port;
        }
      },
    }],
  });
  await vite.listen();
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  const page = await browser.newPage();
  page.setDefaultTimeout(15000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() => {
    localStorage.setItem("loran_admin_token", "fixture");
    document.cookie = "session=fixture; Path=/";
  });
  await page.goto(vite.resolvedUrls.local[0] + "services/asp?tab=prepared");
  await page.getByRole("button", { name: "Prepare actr", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const picker = dialog.getByLabel("Published actr package");
  const prepare = dialog.getByRole("button", { name: "Prepare actr", exact: true });
  for (const source of ["local", publisher]) {
    if (source !== "local") await dialog.getByLabel("Package source").selectOption(source);
    await picker.selectOption(sha256);
    assert.equal(await picker.locator(`option[value="${legacy}"]:disabled`).count(), 1, await picker.innerHTML());
    await dialog.getByLabel("Resource pool").selectOption("pool");
    await prepare.and(page.locator(":enabled")).waitFor();
    assert.equal(await dialog.locator('[name="workload:model"]').count(), source === "local" ? 1 : 0);
  }
  assert(seen.some(({ path, headers }) => path === external && headers.authorization));
  for (const path of [profile_href, keyPath]) {
    const calls = seen.filter((request) => request.path === path);
    assert(calls.length >= (path === keyPath ? 2 : 1));
    for (const { headers } of calls) {
      assert(!headers.authorization && !headers.cookie);
    }
  }
  routes.set(profile_href, { ...routes.get(profile_href), fields: [] });
  await dialog.getByLabel("Package source").selectOption("local");
  await picker.selectOption(sha256);
  await dialog.getByLabel("Resource pool").selectOption("pool");
  await dialog.getByText("Invalid Package Profile signature.", { exact: false }).waitFor();
  assert(await prepare.isDisabled());
  assert.deepEqual(errors, []);
  console.log("PASS Vite proxies, authenticated external preview, signed and empty forms, legacy and tampered profiles");
} finally {
  await browser?.close();
  await vite?.close();
  backend.close();
}
