// Run after npm run build. Only local assets and simulated admin APIs are used.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { preview } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const app = await preview({ preview: { host: "127.0.0.1", port: 0 }, logLevel: "error" });
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
try {
  const page = await browser.newPage({ locale: "en-US" });
  page.setDefaultTimeout(8000);
  await page.addInitScript(() => localStorage.setItem("loran_admin_token", "fixture"));
  const artifact = { actor_type: "afp.example/qwen@1.0.0", sha256: "b".repeat(64) };
  const pool = { id: "gpu", name: "VM", enabled: true, online: true, backend: "vm", profiles: ["actr.container/1"] };
  let registered = false;
  const writes = [];
  await page.route("**/admin/api/**", async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname.slice("/admin/api".length);
    let json = {};
    if (path === "/publisher-signing-requests") json = [];
    if (path === "/services/asp/inventory") json = {
      pools: [pool, { ...pool, id: "offline", online: false }, { ...pool, id: "k8s", backend: "kubernetes" }],
      pool_packages: registered ? [{ pool_id: pool.id, artifact }] : [],
    };
    if (path === "/pool-packages") {
      writes.push(request.postDataJSON());
      json = { id: "probe" };
    }
    if (path === "/pool-packages/probe") {
      if (request.method() === "POST") registered = true;
      json = { artifact, size: 1234 };
    }
    await route.fulfill({ json });
  });
  await page.goto("http://127.0.0.1:" + app.httpServer.address().port + "/admin/packages");
  const button = name => page.getByRole("button", { name, exact: true });
  await button("Register local package").click();
  const form = page.getByRole("dialog");
  assert.equal(await form.locator("option").count(), 1);
  assert.equal(await form.getByRole("button").count(), 3);
  const input = form.getByPlaceholder("qwen3-32b.actr");
  await input.fill("model.actr");
  await button("Verify file").click();
  await button("Confirm registration").waitFor();
  assert.equal(registered, false);
  await input.fill("another.actr");
  assert.equal(await button("Confirm registration").count(), 0);
  await button("Verify file").click();
  await button("Confirm registration").click();
  await page.getByText(artifact.actor_type, { exact: true }).waitFor();
  assert.equal(registered, true);
  assert.deepEqual(writes, [
    { pool_id: "gpu", filename: "model.actr" },
    { pool_id: "gpu", filename: "another.actr" },
  ]);
  // Exercise the localized dialog without duplicating translations in the test.
  const { poolPackageLabels } = await import("../src/locales/zh-Hans.ts");
  await page.addInitScript(() => Object.defineProperty(navigator, "language", { value: "zh-CN" }));
  await page.reload();
  await button(poolPackageLabels.register).click();
  await page.getByRole("dialog", { name: poolPackageLabels.title }).waitFor();
  await button(poolPackageLabels.verify).waitFor();
  console.log("PASS VM filter, inspection, edit invalidation, confirmation and inventory refresh");
} finally {
  await browser.close();
  await app.close();
}
