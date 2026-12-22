// Browser coverage for the signing form. The Loran fullstack tests exercise
// the multipart parser, Signer, Publisher Registry and Package Store.
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const folder = await mkdtemp(join(tmpdir(), "loran-signing-"));
const signers = ["a.example", "b.example"].map((publisher, i) => ({
  publisher, signing_key_id: "actr-pub-" + String(i + 1).repeat(16),
}));
const review = {
  review_sha256: "d".repeat(64),
  changes: ["dependencies.service.actr = b.example/EchoService"],
  files: [{ path: "manifest.lock.toml", size: 300, sha256: "a".repeat(64) }],
  version_conflict: false,
};
const release = {
  id: 1, ...signers[1], actr_type: "b.example/EchoFront@1.2.3", runtime: "keel.guest/1",
  status: "pending_review", signing_available: true, manifest_sha256: "e".repeat(64),
};
let browser, vite;
try {
  await writeFile(join(folder, "manifest.toml"), 'format = "actr-package/2"');
  await writeFile(join(folder, "manifest.lock.toml"), "[metadata]");
  vite = await createServer({ server: { host: "127.0.0.1", port: 0 } });
  await vite.listen();
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  const page = await browser.newPage();
  page.setDefaultTimeout(10_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.addInitScript(() => localStorage.setItem("loran_admin_token", "fixture"));

  const base = "/admin/api/publisher-signing-requests";
  let approval, selected;
  await page.route("**/admin/api/**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    let json = {};
    if (url.pathname === base && request.method() === "POST") {
      selected = url.searchParams.get("publisher");
      json = release;
    } else if (url.pathname === base) json = [];
    else if (url.pathname === base + "/signers") json = signers;
    else if (url.pathname === base + "/check-manifest") json = ["manifest.lock.toml"];
    else if (url.pathname === base + "/1/review") json = review;
    else if (url.pathname === base + "/1/approve") {
      approval = request.postDataJSON();
      json = { ...release, status: "approved" };
    } else if (url.pathname.endsWith("/capabilities")) json = { realm_writes_enabled: true };
    await route.fulfill({ json });
  });

  await page.goto(vite.resolvedUrls.local[0] + "packages");
  const button = (name) => page.getByRole("button", { name, exact: true });
  const dialog = page.getByRole("dialog");
  await button("Upload signing files").click();
  await dialog.locator("input[type=file]").setInputFiles(folder);
  assert(await button("Submit for review").isDisabled());
  await dialog.getByRole("combobox").selectOption("b.example");
  await button("Submit for review").click();
  await dialog.getByText(review.changes[0], { exact: true }).waitFor();
  assert.equal(selected, "b.example");
  await dialog.getByText(review.files[0].sha256).waitFor();
  review.version_conflict = true;
  await button("Cancel").click();
  await button("Review").click();
  await dialog.getByRole("alert").waitFor();
  assert(await button("Approve review").isDisabled());
  review.version_conflict = false;
  await button("Cancel").click();
  await button("Review").click();
  await button("Approve review").click();
  await button("Sign and publish").waitFor();
  assert.deepEqual(approval, { review_sha256: review.review_sha256 });

  signers.pop();
  await writeFile(join(folder, "manifest.sig"), "signed");
  await button("Upload signing files").click();
  await dialog.getByText(signers[0].signing_key_id).waitFor();
  await dialog.locator("input[type=file]").setInputFiles(folder);
  await dialog.getByRole("alert").filter({ hasText: "manifest.sig" }).waitFor();
  assert(await button("Submit for review").isDisabled());
  assert.deepEqual(errors, []);
  console.log("PASS Publisher selection, review, version conflict and signed folder rejection");
} finally {
  await browser?.close();
  await vite?.close();
  await rm(folder, { recursive: true, force: true });
}
