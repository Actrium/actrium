import { poolPackageLabels as chinese } from "../locales/zh-Hans";

const english: typeof chinese = {
  register: "Register local package",
  title: "Register a local actr package",
  pool: "Resource pool",
  target: "Target resource pool",
  noPools: "No online OCI VM pools available",
  file: "Local file",
  description: "Only signed OCI package metadata is registered. Each start verifies the local file and stops on failure without downloading a replacement.",
  pending: "Keep this dialog open while the Agent verifies the file. Large packages may take several minutes.",
  verified: "Signature and digest verified",
  bytes: "bytes",
  cancel: "Cancel",
  verify: "Verify file",
  confirm: "Confirm registration",
  verifyError: "Verification failed.",
  registerError: "Registration failed.",
  refresh: "Package registered. Refresh the resource pool list.",
  packages: "Local packages",
  local: "Local",
};

export const poolPackageLabels = navigator.language.toLowerCase().startsWith("zh") ? chinese : english;
