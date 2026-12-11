export type WorkloadValue = string | number | boolean;

export interface DeploymentField {
  name: string;
  type: "string" | "integer" | "boolean";
  required: boolean;
  description?: string;
  input: "text" | "number" | "checkbox" | "password" | "url";
  constraints?: { allowed_schemes: ("http" | "https")[] };
}

export interface DeploymentProfile {
  kind: "actr.package.deployment-profile";
  schema_version: 1;
  package: { sha256: string; actr_type: string; workload_profile: string };
  manifest_sha256: string;
  fields: DeploymentField[];
  signature: { algorithm: string; key_id: string; value: string };
}

export interface DeploymentProfileKey {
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

export async function verifyDeploymentProfile(
  document: DeploymentProfile,
  digest: string,
  keys: DeploymentProfileKey[],
): Promise<DeploymentField[]> {
  const { signature, ...payload } = document;
  if (payload.kind !== "actr.package.deployment-profile" || payload.schema_version !== 1
      || payload.package.sha256 !== digest || signature.algorithm !== "ed25519") {
    throw new Error("Deployment Profile does not match the selected release.");
  }
  const trusted = keys.find((key) => key.key_id === signature.key_id);
  if (!trusted) throw new Error("Deployment Profile signing key is not trusted.");
  const key = await crypto.subtle.importKey("raw", decode(trusted.public_key), "Ed25519", false, ["verify"]);
  if (!await crypto.subtle.verify("Ed25519", key, decode(signature.value), new TextEncoder().encode(canonical(payload)))) {
    throw new Error("Invalid Deployment Profile signature.");
  }
  return payload.fields;
}

export function readWorkloadConfig(
  fields: DeploymentField[],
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
