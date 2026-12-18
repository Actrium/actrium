export type WorkloadValue = string | number | boolean;

export interface PackageProfileField {
  name: string;
  type: "string" | "integer" | "boolean";
  required: boolean;
  description?: string;
  input: "text" | "number" | "checkbox" | "password" | "url";
  constraints?: { allowed_schemes: ("http" | "https")[] };
}

export interface PackageProfile {
  kind: "actr.package.profile";
  schema_version: 1;
  package: { sha256: string; actr_type: string; workload_profile: string };
  manifest_sha256: string;
  fields: PackageProfileField[];
  signature: { algorithm: string; key_id: string; value: string };
}

export interface PackageProfileKey {
  key_id: string;
  public_key: string;
}

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (typeof value === "object" && value !== null) {
    const record = value as Record<string, unknown>;
    return `{${Object.keys(record).sort().map((key) =>
      `${JSON.stringify(key)}:${canonical(record[key])}`
    ).join(",")}}`;
  }
  return JSON.stringify(value);
}

function decode(value: string): Uint8Array<ArrayBuffer> {
  if (!/^[\w-]+$/.test(value)) throw new Error("Invalid Profile signature encoding.");
  return Uint8Array.from(atob(value.replace(/-/g, "+").replace(/_/g, "/")), (byte) => byte.charCodeAt(0));
}

// External forms are rendered before the archive is available. Restrict signed
// field definitions to the controls and values supported by the deployment API.
function validField(field: PackageProfileField): boolean {
  if (!field || typeof field.name !== "string" || !/^[A-Za-z0-9_-]{1,64}$/.test(field.name)
      || typeof field.required !== "boolean"
      || (field.description !== undefined && typeof field.description !== "string")) return false;
  const schemes = field.constraints?.allowed_schemes;
  if (field.constraints !== undefined && (field.type !== "string" || !Array.isArray(schemes)
      || !schemes.length || !schemes.every((scheme) => scheme === "http" || scheme === "https"))) return false;
  return (field.type === "string" && ["text", "password", "url"].includes(field.input))
    || (field.type === "integer" && field.input === "number")
    || (field.type === "boolean" && field.input === "checkbox");
}

export async function verifyPackageProfile(
  document: PackageProfile,
  digest: string,
  actrType: string,
  runtime: string,
  trusted: PackageProfileKey,
): Promise<PackageProfileField[]> {
  const { signature, ...payload } = document;
  if (payload.kind !== "actr.package.profile" || payload.schema_version !== 1
      || payload.package.actr_type !== actrType || payload.package.workload_profile !== runtime
      || payload.package.sha256 !== digest || signature.algorithm !== "ed25519") {
    throw new Error("Package Profile does not match the selected release.");
  }
  if (trusted.key_id !== signature.key_id || !/^actr-pub-[0-9a-f]{16}$/.test(signature.key_id)) throw new Error("Package Profile signing key is not trusted.");
  const raw = Uint8Array.from(atob(trusted.public_key), (c) => c.charCodeAt(0));
  const fingerprint = new Uint8Array(await crypto.subtle.digest("SHA-256", raw));
  const id = Array.from(fingerprint.slice(0, 8), (b) => b.toString(16).padStart(2, "0")).join("");
  if (trusted.key_id !== "actr-pub-" + id) throw new Error("Publisher key ID mismatch.");
  const key = await crypto.subtle.importKey("raw", raw, "Ed25519", false, ["verify"]);
  if (!await crypto.subtle.verify("Ed25519", key, decode(signature.value), new TextEncoder().encode(canonical(payload)))) {
    throw new Error("Invalid Package Profile signature.");
  }
  if (!Array.isArray(payload.fields) || payload.fields.length > 128 || !payload.fields.every(validField)
      || new Set(payload.fields.map((field) => field.name)).size !== payload.fields.length) {
    throw new Error("Invalid Package Profile field definitions.");
  }
  return payload.fields;
}

export function readWorkloadConfig(
  fields: PackageProfileField[],
  form: FormData,
): Record<string, WorkloadValue> {
  return Object.fromEntries(fields.flatMap((field): [string, WorkloadValue][] => {
    const raw = form.get(`workload:${field.name}`);
    if (typeof raw !== "string" || raw === "") {
      if (field.required) throw new Error(`Enter ${field.name}.`);
      return [];
    }
    if (field.type === "integer") {
      if (!/^-?\d+$/.test(raw) || !Number.isSafeInteger(Number(raw))) {
        throw new Error(`Enter a safe integer for ${field.name}.`);
      }
      return [[field.name, Number(raw)]];
    }
    if (field.type === "boolean") {
      if (raw !== "true" && raw !== "false") throw new Error(`Enter a boolean for ${field.name}.`);
      return [[field.name, raw === "true"]];
    }
    if (field.input === "url" || field.constraints?.allowed_schemes.length) {
      const parsed = URL.canParse(raw) ? new URL(raw) : null;
      const schemes = field.constraints?.allowed_schemes ?? [];
      if (!parsed || !schemes.some((scheme) => parsed.protocol === `${scheme}:`)) {
        throw new Error(`Enter a valid URL for ${field.name} (${schemes.join(" or ")}).`);
      }
    }
    return [[field.name, raw]];
  }));
}
