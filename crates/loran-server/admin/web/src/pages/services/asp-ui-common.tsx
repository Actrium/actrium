import { managementButton } from "../../components/ui/ManagementControls";

export const field =
  "mt-1 w-full rounded-lg border border-gray-300 bg-white px-3 py-2 text-sm";
export const pageSize = 10;
export type TabId =
  | "overview"
  | "pools"
  | "publishers"
  | "prepared"
  | "managed";

export type Run = (
  action: () => Promise<unknown>,
  success: string,
) => Promise<void>;
export interface FeedbackProps {
  error: string;
  notice: string;
  clearFeedback: () => void;
}

export function ActionFeedback({
  error,
  notice,
}: Pick<FeedbackProps, "error" | "notice">) {
  return (
    <>
      {error && (
        <p
          role="alert"
          className="rounded-lg bg-red-50 p-3 text-sm text-red-700"
        >
          {error}
        </p>
      )}
      {notice && (
        <p
          role="status"
          className="rounded-lg bg-green-50 p-3 text-sm text-green-800"
        >
          {notice}
        </p>
      )}
    </>
  );
}

export function PageNav({
  page,
  count,
  onChange,
}: {
  page: number;
  count: number;
  onChange: (page: number) => void;
}) {
  if (count <= 1) return null;
  return (
    <div className="flex items-center justify-between border-t border-gray-100 px-4 py-3 text-sm text-gray-500">
      <span>
        Page {page + 1} of {count}
      </span>
      <div className="flex gap-2">
        <button
          type="button"
          className={managementButton.secondary}
          disabled={page === 0}
          onClick={() => onChange(page - 1)}
        >
          Previous
        </button>
        <button
          type="button"
          className={managementButton.secondary}
          disabled={page + 1 >= count}
          onClick={() => onChange(page + 1)}
        >
          Next
        </button>
      </div>
    </div>
  );
}
