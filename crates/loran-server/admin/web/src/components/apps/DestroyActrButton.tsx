import { useState } from "react";
import type { AspManagedService } from "../../lib/api";
import { managementButton } from "../ui/ManagementControls";
import { ManagementDialog } from "../ui/ManagementDialog";

export function DestroyActrButton({
  service,
  disabled,
  onConfirm,
}: {
  service: AspManagedService;
  disabled: boolean;
  onConfirm: () => void;
}) {
  const [confirming, setConfirming] = useState(false);
  // A first start can be canceled. A blocked restart still owns a deployment.
  const canDestroy =
    service.state === "running" ||
    service.state === "stopped" ||
    (service.state === "blocked" &&
      service.application_managed &&
      !!service.actr_id &&
      service.profile_sequence != null) ||
    (service.state === "failed" &&
      (!service.application_managed || service.profile_sequence != null));
  if (!canDestroy) return null;

  return (
    <>
      <button
        type="button"
        className={managementButton.danger}
        disabled={disabled}
        onClick={() => setConfirming(true)}
      >
        Destroy actr
      </button>
      {confirming && (
        <ManagementDialog
          title="Destroy actr"
          busy={false}
          onClose={() => setConfirming(false)}
        >
          <div className="space-y-3 text-sm text-gray-700 [overflow-wrap:anywhere]">
            <p>
              Destroy <strong>{service.name}</strong> in{" "}
              <strong>{service.app_id}</strong>? This permanently deletes its
              dedicated data. Other actrs that depend on it may stop working.
            </p>
            <p>
              ASP releases the resource budget after cleanup. If this is the
              last actr, ASP also retires the application.
              {!service.pool_online &&
                " Cleanup may have to wait for the resource pool to reconnect."}
            </p>
            <div className="flex flex-wrap justify-end gap-2">
              <button
                type="button"
                className={managementButton.secondary}
                onClick={() => setConfirming(false)}
              >
                Cancel
              </button>
              <button
                type="button"
                className={managementButton.danger}
                disabled={disabled}
                onClick={() => {
                  setConfirming(false);
                  onConfirm();
                }}
              >
                Confirm destruction
              </button>
            </div>
          </div>
        </ManagementDialog>
      )}
    </>
  );
}
