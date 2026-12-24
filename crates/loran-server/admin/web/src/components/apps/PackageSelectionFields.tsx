import { useEffect, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import { api, type AppPackage, type LocalFront, type PackageSelection, type PublishedPackage } from "../../lib/api";
import { PackageCombobox, PackageDetailsDisclosure } from "./PackageCombobox";
import { ActrDependencyTree } from "./ActrDependencyTree";
import { packageBindings, reaches } from "./dependencyGraph";

const emptyPackage = (): AppPackage => ({ href: "", sha256: "", type: "" });
export const emptyPackageSelection = (): PackageSelection => ({
  primary_package: "service",
  front_package: "front",
  packages: { service: emptyPackage(), front: emptyPackage() },
});
const packageFields = ["href", "sha256", "type"] as const;
type PackageField = (typeof packageFields)[number];
const maxPackages = 32;
const packageReference = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const publisherKey = "actr-pub-[0-9a-f]{16}";
const validPublisherKey = new RegExp(`^${publisherKey}$`);

export function validLocalFrontPath(path: string): boolean {
  const bytes = new TextEncoder();
  if (path.trim() !== path || /[\\:\p{Cc}]/u.test(path)) return false;
  const filename = path.slice(path.lastIndexOf("/") + 1);
  if (!filename.endsWith(".actr") || filename === ".actr") return false;
  if (!path.startsWith("/")) return !path.includes("/") && bytes.encode(path).length <= 255;
  if (bytes.encode(path).length > 1023 || /[%\u200e\u200f\u202a-\u202e\u2066-\u2069]/u.test(path)) return false;
  if (path.slice(1).split("/").some((part) => !part || part === "." || part === ".." || bytes.encode(part).length > 255)) return false;
  return !/^\/(?:private\/)?(?:bin|dev|etc|library|net|network|proc|root|run|sbin|sys|system|usr|var\/(?:db|root|run))(?:\/|$)/i.test(path);
}

const packagePlaceholders: Record<PackageField, string> = {
  href: "/Users/you/project/front.actr",
  sha256: "SHA-256 (64 lowercase hex digits)",
  type: "publisher.example/program@1.0.0",
};

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

const hasOwn = (object: object, key: string) => Object.prototype.hasOwnProperty.call(object, key);

type ParsedSelection =
  | { selection: PackageSelection; error: null }
  | { selection: null; error: string };

export function parseSelection(text: string): ParsedSelection {
  const invalid = (error: string): ParsedSelection => ({ selection: null, error });
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return invalid("Package selection is not valid JSON.");
  }
  if (!isObject(value)) return invalid("Package selection must be an object.");
  const { primary_package, front_package, packages } = value;
  if (
    typeof primary_package !== "string" || typeof front_package !== "string" ||
    !isObject(packages) || primary_package === front_package ||
    !hasOwn(packages, primary_package) || !hasOwn(packages, front_package)
  ) {
    return invalid("primary_package and front_package must refer to two distinct package entries.");
  }
  const entries = Object.entries(packages);
  if (entries.length < 2 || entries.length > maxPackages) {
    return invalid("Package selection must contain 2–32 packages.");
  }
  for (const [ref, pkg] of entries) {
    if (!packageReference.test(ref)) return invalid(`Invalid package reference: ${ref}.`);
    if (!isObject(pkg) || typeof pkg.href !== "string" || typeof pkg.type !== "string") {
      return invalid(`Package "${ref}" needs string href and type fields.`);
    }
    if (pkg.display_name !== undefined) {
      if (
        typeof pkg.display_name !== "string" ||
        !pkg.display_name ||
        pkg.display_name.trim() !== pkg.display_name ||
        Array.from(pkg.display_name).length > 128 ||
        /\p{Cc}/u.test(pkg.display_name)
      ) {
        return invalid(`Package "${ref}" display_name must be a non-empty trimmed string of at most 128 characters.`);
      }
    }
    const local = pkg.local_path;
    if (local !== undefined) {
      if (ref !== front_package || !isObject(local) || typeof local.allow_rebuild !== "boolean" ||
          typeof local.signing_key_id !== "string" || !validPublisherKey.test(local.signing_key_id) ||
          !isObject(pkg.dependencies) || pkg.dependencies.service !== primary_package) {
        return invalid("Local Front needs a Publisher signing key and a binding to the main actr.");
      }
      if (!validLocalFrontPath(pkg.href)) return invalid("Enter a safe absolute .actr path or a file name.");
      if (local.allow_rebuild) {
        if (pkg.sha256 !== undefined) return invalid("Omit SHA-256 for a rebuildable local Front.");
      } else if (typeof pkg.sha256 !== "string") {
        return invalid("A fixed local Front needs a SHA-256 digest.");
      }
    } else if (typeof pkg.sha256 !== "string") {
      return invalid(`Package "${ref}" needs a string sha256 field.`);
    }
    if (pkg.dependencies !== undefined) {
      if (!isObject(pkg.dependencies)) return invalid(`Dependencies of "${ref}" must be an object.`);
      for (const [alias, target] of Object.entries(pkg.dependencies)) {
        if (!alias || alias.trim() !== alias || typeof target !== "string" || !hasOwn(packages, target)) {
          return invalid(`Package "${ref}" has an invalid dependency binding for "${alias}".`);
        }
      }
      if (ref === front_package && pkg.dependencies.service !== undefined &&
          pkg.dependencies.service !== primary_package) {
        return invalid("The Front's service dependency must point to the main actr.");
      }
    }
  }
  // Every editable field was checked above. Keep each whole entry, including
  // dependency bindings and extensions that have no field in the simple form.
  const selection = { primary_package, front_package, packages: packages as Record<string, AppPackage> };
  const bindings = packageBindings(selection);
  for (const ref of Object.keys(packages)) {
    if (Object.values(bindings(ref)).some((target) => reaches(target, ref, bindings))) {
      return invalid("Package dependencies cannot contain a cycle.");
    }
  }
  return { selection, error: null };
}

export function selectionComplete(selection: PackageSelection): boolean {
  return Object.values(selection.packages).every((pkg) => {
    if (!pkg.href.trim() || !pkg.type.trim()) return false;
    if (pkg.local_path?.allow_rebuild) return true;
    return Boolean(pkg.sha256 && /^[0-9a-f]{64}$/.test(pkg.sha256));
  });
}

function hasDependent(selection: PackageSelection, target: string): boolean {
  return Object.entries(selection.packages).some(([ref, pkg]) =>
    ref !== target && Object.values(pkg.dependencies ?? {}).includes(target),
  );
}

function PackageSlot({
  pkg,
  label,
  prefix,
  detailsId,
  required,
  disabled,
  loading,
  items,
  onPick,
  onChange,
  children,
}: {
  pkg: AppPackage;
  label: string;
  prefix: string;
  detailsId: string;
  required: boolean;
  disabled: boolean;
  loading: boolean;
  items: PublishedPackage[];
  onPick: (item: PublishedPackage) => void;
  onChange: (field: PackageField, value: string) => void;
  children?: ReactNode;
}) {
  const isLocal = Boolean(pkg.local_path);
  return (
    <fieldset className="space-y-2 rounded-lg border border-gray-200 bg-gray-50 p-3">
      <legend className="px-1 text-sm font-medium text-gray-800">{label}</legend>
      {isLocal ? (
        <div className="grid gap-1.5">
          {packageFields
            .filter((field) => field !== "sha256" || !pkg.local_path?.allow_rebuild)
            .map((field) => (
              <input
                key={field}
                type="text"
                aria-label={prefix + " " + field}
                required={required}
                value={pkg[field] ?? ""}
                pattern={field === "sha256" ? "[0-9a-f]{64}" : undefined}
                placeholder={packagePlaceholders[field]}
                onChange={(event) =>
                  onChange(field, field === "href" ? event.target.value : event.target.value.trim())
                }
                className="w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm font-mono"
              />
            ))}
        </div>
      ) : (
        <>
          <PackageCombobox
            items={items}
            selected={pkg}
            label={label}
            disabled={disabled}
            loading={loading}
            onPick={onPick}
          />
          {required && (!pkg.href || !pkg.type || !pkg.sha256) && (
            <input
              tabIndex={-1}
              aria-hidden="true"
              required
              disabled={disabled}
              value=""
              onChange={() => {}}
              className="sr-only"
            />
          )}
          <PackageDetailsDisclosure pkg={pkg} detailsId={detailsId} />
        </>
      )}
      {children}
    </fieldset>
  );
}

export function PackageSelectionFields({ selection, setSelection, required, disabled }: {
  selection: PackageSelection;
  setSelection: Dispatch<SetStateAction<PackageSelection>>;
  required: boolean;
  disabled: boolean;
}) {
  const extraServices = Object.keys(selection.packages).filter(
    (ref) => ref !== selection.primary_package && ref !== selection.front_package,
  );
  const front = selection.packages[selection.front_package];
  const [published, setPublished] = useState<PublishedPackage[]>([]);
  const [loading, setLoading] = useState(true);
  const [catalogError, setCatalogError] = useState("");

  useEffect(() => {
    let active = true;
    setLoading(true);
    setCatalogError("");
    api.listPublishedPackages().then((items) => {
      if (active) setPublished(items);
    }).catch((err) => {
      if (active) {
        setCatalogError(err instanceof Error ? err.message : "Could not load published packages.");
      }
    }).finally(() => {
      if (active) setLoading(false);
    });
    return () => { active = false; };
  }, []);

  const servicePackages = published.filter((item) => item.runtime !== "keel.guest/1");
  const frontPackages = published.filter((item) => item.runtime === "keel.guest/1");

  function pickPackage(ref: string, item: PublishedPackage) {
    const { href, sha256, actr_type: type } = item;
    const displayName = item.display_name?.trim();
    setSelection((current) => {
      const next: AppPackage = { ...current.packages[ref], href, sha256, type };
      if (displayName) next.display_name = displayName;
      else delete next.display_name;
      return { ...current, packages: { ...current.packages, [ref]: next } };
    });
  }

  function updatePackage(ref: string, field: PackageField, value: string) {
    setSelection((current) => ({
      ...current,
      packages: { ...current.packages, [ref]: { ...current.packages[ref], [field]: value } },
    }));
  }

  function updateLocalFront(local: LocalFront | undefined) {
    setSelection((current) => {
      const ref = current.front_package;
      const existing = current.packages[ref];
      const next = { ...existing };
      if (Boolean(existing.local_path) !== Boolean(local)) {
        next.href = "";
        next.type = "";
        next.sha256 = "";
      }
      if (local) {
        next.local_path = local;
        next.dependencies = { ...next.dependencies, service: current.primary_package };
        if (local.allow_rebuild) delete next.sha256;
        else next.sha256 ??= "";
      } else {
        delete next.local_path;
        next.sha256 ??= "";
      }
      return { ...current, packages: { ...current.packages, [ref]: next } };
    });
  }

  function addService() {
    setSelection((current) => {
      if (Object.keys(current.packages).length >= maxPackages) return current;
      let index = 2;
      while (hasOwn(current.packages, `service-${index}`)) index++;
      return { ...current, packages: { ...current.packages, [`service-${index}`]: emptyPackage() } };
    });
  }

  function removeService(ref: string) {
    setSelection((current) => {
      if (ref === current.primary_package || ref === current.front_package || hasDependent(current, ref)) {
        return current;
      }
      const packages = { ...current.packages };
      delete packages[ref];
      return { ...current, packages };
    });
  }

  return (
    <>
      <PackageSlot
        pkg={selection.packages[selection.primary_package]}
        label="Main actr package"
        prefix="main actr"
        detailsId={`pkg-details-${selection.primary_package}`}
        required={required}
        disabled={disabled}
        loading={loading}
        items={servicePackages}
        onPick={(item) => pickPackage(selection.primary_package, item)}
        onChange={(field, value) => updatePackage(selection.primary_package, field, value)}
      />
      {extraServices.map((ref) => {
        const referenced = hasDependent(selection, ref);
        return (
          <PackageSlot
            key={ref}
            pkg={selection.packages[ref]}
            label={`actr package · ${ref}`}
            prefix={`actr package ${ref}`}
            detailsId={`pkg-details-${ref}`}
            required={required}
            disabled={disabled}
            loading={loading}
            items={servicePackages}
            onPick={(item) => pickPackage(ref, item)}
            onChange={(field, value) => updatePackage(ref, field, value)}
          >
            <button
              type="button"
              aria-label={`Remove actr package ${ref}`}
              disabled={disabled || referenced}
              className="justify-self-start rounded border border-gray-300 bg-white px-2 py-1 text-xs disabled:opacity-50"
              onClick={() => removeService(ref)}
            >
              Remove
            </button>
            {referenced && (
              <p className="text-xs text-gray-500">
                {Object.values(front.dependencies ?? {}).includes(ref)
                  ? "Remove the Front binding in JSON before deleting this package."
                  : "Remove its incoming bindings in the dependency tree first."}
              </p>
            )}
          </PackageSlot>
        );
      })}
      <button
        type="button"
        disabled={disabled || Object.keys(selection.packages).length >= maxPackages}
        className="justify-self-start rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm text-gray-700 hover:bg-gray-50 disabled:opacity-50"
        onClick={addService}
      >
        Add actr package
      </button>
      <PackageSlot
        pkg={front}
        label="Front package"
        prefix="front"
        detailsId={`pkg-details-${selection.front_package}`}
        required={required}
        disabled={disabled}
        loading={loading}
        items={frontPackages}
        onPick={(item) => pickPackage(selection.front_package, item)}
        onChange={(field, value) => updatePackage(selection.front_package, field, value)}
      >
        <label className="grid gap-1 text-sm">
          Front source
          <select
            aria-label="Front source"
            className="rounded-lg border border-gray-300 bg-white px-3 py-2"
            disabled={disabled}
            value={front.local_path ? "local" : "https"}
            onChange={(event) => updateLocalFront(
              event.target.value === "local" ? { signing_key_id: "", allow_rebuild: false } : undefined,
            )}
          >
            <option value="https">HTTPS release package</option>
            <option value="local">Local .actr file</option>
          </select>
        </label>
        {front.local_path && (
          <>
            <label className="grid gap-1 text-sm">
              Front signing key ID
              <input
                required
                disabled={disabled}
                className="rounded-lg border border-gray-300 bg-white px-3 py-2 font-mono"
                pattern={publisherKey}
                value={front.local_path.signing_key_id}
                placeholder="actr-pub-0123456789abcdef"
                onChange={(event) => updateLocalFront({
                  ...front.local_path!,
                  signing_key_id: event.target.value.trim(),
                })}
              />
            </label>
            <label className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                disabled={disabled}
                checked={front.local_path.allow_rebuild}
                onChange={(event) => updateLocalFront({ ...front.local_path!, allow_rebuild: event.target.checked })}
              />
              Allow rebuilds signed by this key
            </label>
            <p className="text-xs text-gray-500">
              The signed Profile includes the path or file name. Actrium requests permission before opening the file.
            </p>
          </>
        )}
      </PackageSlot>
      <ActrDependencyTree selection={selection} setSelection={setSelection} disabled={disabled} />
      {catalogError && (
        <p role="alert" className="text-xs text-red-700">
          {catalogError} (You can still edit JSON.)
        </p>
      )}
      {!loading && !catalogError && published.length === 0 && (
        <p className="text-xs text-gray-500">
          No published .actr packages found. Publish packages in Actr Publisher or add an external source under the Actr Publishers tab.
        </p>
      )}
    </>
  );
}
