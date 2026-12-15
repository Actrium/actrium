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
const actions = [];
const appId = "notes@afp.example.test";
const appPath = "/apps/" + encodeURIComponent(appId);
const capabilities = {
  realm_writes_enabled: true, max_members_per_realm: 20, provider_id: "afp.example.test",
  package_verifier_available: false, connection_defaults: defaults, wss_relay_url: "wss://afp.example.test/relay",
};
let template;
let appRequest;
await page.route("**/admin/api/**", async (route) => {
  const request = route.request();
  const path = new URL(request.url()).pathname.slice("/admin/api".length);
  if (request.method() === "POST" && path.startsWith("/asp-management/services/")) {
    actions.push({ path, body: request.postDataJSON() });
    if (actions.length === 1) return route.fulfill({ status: 503, json: { error: "ASP unavailable" } });
    const id = path.split("/")[3];
    inventory.services = inventory.services.filter((s) => s.id !== id);
    return route.fulfill({ status: 202, json: { service_id: id, phase: "queued" } });
  }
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
    [appPath]: { app: { app_id: appId, status: "active", enabled: true, policy: { membership: "invite-only" } } },
    [appPath + "/profile"]: { profile: null },
    [appPath + "/members"]: { members: [], invites: [] },
    [appPath + "/management-client"]: { connected: false },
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

  inventory.services = ["running", "stopped", "pending", "failed"].map((state, index) => ({
    id: "service-" + index, name: "Notes " + index, app_id: appId, state,
    service_type: catalog[index + 1].actr_type, service_digest: catalog[index + 1].sha256,
    application_managed: true, dependency_service_ids: [], profile_sequence: index === 3 ? null : 1,
    pool_online: true, health: index === 0 ? "ready" : "unknown", actr_id: index < 2 ? "actr-" + index : null,
  }));
  const blocked = { ...inventory.services[1], state: "blocked", dependency_service_ids: ["deleted-upstream"] };
  inventory.services.push(
    { ...blocked, id: "service-4", name: "Blocked restart", actr_id: "actr-4" },
    { ...blocked, id: "service-5", name: "Blocked first start", actr_id: null },
  );
  await page.goto(base + "/admin/services/asp?tab=prepared");
  await button(page, "Prepare actr").click();
  const prepare = page.getByRole("dialog", { name: "Prepare actr" });
  await field(prepare, "actr name").waitFor();
  await prepare.getByLabel("Published actr package").waitFor();
  await button(prepare, "Cancel").click();
  await page.getByRole("tab", { name: "Managed actrs" }).click();
  await page.getByRole("heading", { name: "Managed actrs" }).waitFor();
  const row = (name) => page.getByRole("row").filter({ hasText: name });
  const destroy = page.getByRole("dialog", { name: "Destroy actr", exact: true });
  await button(row("Notes 0"), "Destroy actr").click();
  assert.match(await destroy.innerText(), /Notes 0.*notes@afp\.example\.test/);
  assert.match(await destroy.innerText(), /last actr.*retires the application/);
  await button(destroy, "Cancel").click();
  assert.equal(actions.length, 0);
  assert.equal(await button(row("Notes 2"), "Destroy actr").count(), 0);
  assert.equal(await button(row("Notes 3"), "Destroy actr").count(), 0);
  assert.equal(await button(row("Blocked restart"), "Destroy actr").count(), 1);
  assert.equal(await button(row("Blocked first start"), "Destroy actr").count(), 0);
  await button(row("Notes 0"), "Destroy actr").click();
  await button(destroy, "Confirm destruction").click();
  await page.getByRole("alert").filter({ hasText: "ASP unavailable" }).waitFor();
  assert.equal(actions.length, 1);

  // The confirmation must be usable above the native Details dialog.
  await button(row("Notes 0"), "Details").click();
  const details = page.getByRole("dialog", { name: "Notes 0" });
  await button(details, "Destroy actr").click();
  await button(destroy, "Confirm destruction").click();
  await details.waitFor({ state: "hidden" });
  await row("Notes 0").waitFor({ state: "hidden" });
  assert.equal(actions.length, 2);
  assert.deepEqual(actions[1], actions[0]);
  assert.equal(actions[0].path, "/asp-management/services/service-0/actions");
  assert.equal(actions[0].body.action, "delete");
  assert.match(actions[0].body.request_id, /^[0-9a-f-]{36}$/);

  capabilities.realm_writes_enabled = false;
  await page.reload();
  await button(row("Notes 1"), "Destroy actr").waitFor();
  assert(await button(row("Notes 1"), "Destroy actr").isDisabled());
  capabilities.realm_writes_enabled = true;
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(base + "/admin" + appPath);
  const managed = page.getByRole("region", { name: "Managed actrs" });
  const item = (name) => managed.getByRole("listitem").filter({ hasText: name });
  await button(item("Notes 1"), "Destroy actr").click();
  assert(await destroy.evaluate(d => d.scrollWidth <= d.clientWidth));
  await button(destroy, "Confirm destruction").click();
  await managed.getByText(/Notes 1/).waitFor({ state: "hidden" });
  assert.equal(actions.length, 3);
  assert.equal(actions[2].path, "/asp-management/services/service-1/actions");
  assert.equal(actions[2].body.action, "delete");
  assert.equal(await button(item("Blocked first start"), "Cancel actr deployment").count(), 1);
  assert.equal(await button(item("Blocked first start"), "Destroy actr").count(), 0);
  assert.equal(await button(item("Blocked restart"), "Cancel actr deployment").count(), 0);
  await button(item("Blocked restart"), "Destroy actr").click();
  await button(destroy, "Confirm destruction").click();
  await item("Blocked restart").waitFor({ state: "hidden" });
  assert.equal(actions.length, 4);
  assert.equal(actions[3].path, "/asp-management/services/service-4/actions");
  assert.equal(actions[3].body.action, "delete");
  assert.deepEqual(errors, []);
  console.log("PASS Loran dependency tree, JSON switch, network restore and ASP actr destruction");
} finally {
  await browser.close();
  await vite.close();
}
