// Run from admin/web with PLAYWRIGHT_MODULE pointing to a Playwright installation.
// This exercises the actual UI against disposable API fixtures.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { createServer } from "vite";

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
const vite = await createServer({ server: { host: "127.0.0.1", port: 0 }, logLevel: "error" });
await vite.listen();
const base = "http://127.0.0.1:" + vite.httpServer.address().port;
const page = await browser.newPage({ locale: "en-US", viewport: { width: 1280, height: 900 } });
page.setDefaultTimeout(8000);
await page.addInitScript(() => localStorage.setItem("loran_admin_token", "local-ui-fixture"));
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));

const fixture = (name, digest, runtime = "actr.native/1") => ({
  href: "https://packages.example.test/" + name + ".actr",
  sha256: digest.repeat(64), actr_type: "example.test/" + name + "@1", runtime,
});
const catalog = [fixture("front", "a", "keel.guest/1"), fixture("notebook", "b"), fixture("index", "c"), fixture("summary", "d"), fixture("cache", "e")];
const defaults = {
  issuer_url: "https://afp.example.test/issuer", signaling_urls: ["wss://afp.example.test/signal", "wss://afp.example.test/backup"],
  stun_urls: ["stun:stun.example.test"], turn_urls: ["turn:turn.example.test"],
};
const inventory = { pools: [], prepared_services: [], services: [], pending_applications: [] };
const capabilities = {
  realm_writes_enabled: true, max_members_per_realm: 20, provider_id: "afp.example.test",
  package_verifier_available: false, connection_defaults: defaults, wss_relay_url: "wss://afp.example.test/relay",
};
let template;
let appRequest;
await page.route("**/admin/api/**", async (route) => {
  const request = route.request();
  const path = new URL(request.url()).pathname.slice("/admin/api".length);
  if (request.method() === "POST" && path === "/application-templates") {
    template = { id: "tpl-test", ...request.postDataJSON() };
    return route.fulfill({ status: 201, json: template });
  }
  if (request.method() === "POST" && path === "/apps") {
    appRequest = request.postDataJSON();
    return route.fulfill({ status: 201, json: { success: true, app: { app_id: "notes@afp.example.test" } } });
  }
  const data = {
    "/capabilities": capabilities,
    "/application-templates": template ? [template] : [],
    "/published-packages": catalog,
    "/apps": { apps: [] },
    "/services/asp": { status: "configured", url: "https://asp.example.test" },
    "/services/asp/inventory": inventory,
    "/asp-management/dashboard": { ...inventory, publishers: [], packages: {}, operations: [] },
  }[path];
  return route.fulfill(data ? { json: data } : { status: 404, json: { error: "No fixture for " + path } });
});
const button = (scope, name) => scope.getByRole("button", { name, exact: true });
const field = (scope, name) => scope.getByLabel(name, { exact: true });

try {
  await page.goto(base + "/admin/apps/templates");
  await button(page, "Create template").click();
  const dialog = page.getByRole("dialog", { name: "Create template" });
  const editor = dialog.getByLabel("Application template JSON");
  const name = field(dialog, "Template name");
  await name.fill("Notes search");
  await button(dialog, "Edit JSON").click();
  await editor.fill(" \n ");
  await button(dialog, "Visual configuration").click();
  assert.equal(await name.inputValue(), "Notes search");

  async function selectPackage(label, type) {
    await button(dialog, "Select published " + label).click();
    await dialog.getByRole("option").filter({ hasText: type }).click();
  }
  await selectPackage("Front package", catalog[0].actr_type);
  await selectPackage("Main actr package", catalog[1].actr_type);
  for (const [index, pkg] of catalog.slice(2).entries()) {
    await button(dialog, "Add actr package").click();
    await selectPackage("actr package · service-" + (index + 2), pkg.actr_type);
  }
  const tree = dialog.getByRole("group", { name: "actr dependencies" });
  async function addBinding(caller, ref, alias) {
    await button(tree, "Add dependency for " + caller + "@1").click();
    const draft = tree.getByRole("listitem").filter({ has: button(page, "Add") }).last();
    const target = field(draft, "Target actr");
    if (caller !== "notebook") assert.equal(await target.locator('option[value="service"]').count(), 0);
    await target.selectOption(ref);
    await field(draft, "Dependency alias").fill(alias);
    await button(draft, "Add").click();
  }
  await addBinding("notebook", "service-2", "index");
  await addBinding("notebook", "service-3", "summary");
  await addBinding("index", "service-4", "cache");
  await addBinding("summary", "service-4", "cache");
  const shared = tree.locator('[data-actr="service-4"][data-shared="true"]');
  await shared.getByText("Shared reference").waitFor();
  await button(tree, "Collapse index@1 dependencies").click();
  await button(shared, "View cache@1").click();
  assert(await tree.locator('[data-actr="service-4"][data-shared="false"] > div').evaluate((row) => row === document.activeElement));
  await button(dialog, "Edit JSON").click();
  const exported = JSON.parse(await editor.inputValue());
  assert.deepEqual(exported.selection.packages.service.dependencies, { index: "service-2", summary: "service-3" });
  assert.deepEqual(exported.selection.packages["service-2"].dependencies, { cache: "service-4" });
  assert.deepEqual(exported.selection.packages["service-3"].dependencies, { cache: "service-4" });
  await editor.fill(JSON.stringify({ ...exported, name: "Imported notes" }));
  await button(dialog, "Visual configuration").click();
  await shared.waitFor();
  assert.equal(await name.inputValue(), "Imported notes");
  await button(dialog, "Save template").click();
  await dialog.waitFor({ state: "hidden" });
  assert.deepEqual(template.selection, exported.selection);

  await page.goto(base + "/admin/apps");
  await button(page, "Create self-hosted app").click();
  const network = page.locator("details").filter({ hasText: "Connection settings" });
  await network.locator("summary").click();
  assert.equal(await field(network, "Signaling").inputValue(), defaults.signaling_urls.join("\n"));
  assert(await field(network, "Issuer").evaluate((input) => input.readOnly));
  assert(await field(network, "WSS Relay").evaluate((input) => input.readOnly));
  const restore = button(network, "Restore defaults");
  assert(await restore.isDisabled());
  await field(network, "Signaling").fill("");
  await field(network, "STUN").fill("");
  await network.getByText("Disabled", { exact: true }).waitFor();
  await restore.click();
  assert.equal(await field(network, "Signaling").inputValue(), defaults.signaling_urls.join("\n"));
  assert.equal(await field(network, "STUN").inputValue(), defaults.stun_urls[0]);
  assert(await restore.isDisabled());
  await field(page, "Display name").fill("Notes");
  await page.getByLabel("Application template").selectOption(template.id);
  await field(network, "Signaling").fill(" ");
  await field(network, "STUN").fill("");
  await field(network, "TURN").fill("  turns:custom.example.test  ");
  const appCreated = page.waitForResponse((response) => new URL(response.url()).pathname === "/admin/api/apps" && response.request().method() === "POST");
  await button(page, "Next").click();
  await appCreated;
  assert.deepEqual(appRequest.connection_overrides, { stun_urls: [], turn_urls: ["turns:custom.example.test"] });

  await page.goto(base + "/admin/services/asp?tab=prepared");
  await button(page, "Prepare actr").click();
  const prepare = page.getByRole("dialog", { name: "Prepare actr" });
  await field(prepare, "actr name").waitFor();
  await prepare.getByLabel("Published actr package").waitFor();
  await button(prepare, "Cancel").click();
  await page.getByRole("tab", { name: "Managed actrs" }).click();
  await page.getByRole("heading", { name: "Managed actrs" }).waitFor();
  assert.deepEqual(errors, []);
  console.log("PASS Loran dependency tree, JSON switch, network restore and ASP labels");
} finally {
  await browser.close();
  await vite.close();
}
