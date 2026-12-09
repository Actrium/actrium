import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Check, ChevronDown, ChevronRight, Copy, Search, X } from "lucide-react";
import type { AppPackage, PublishedPackage } from "../../lib/api";
import { copyText } from "../../lib/utils";
import { ManagementStatus } from "../ui/ManagementControls";

function escapeRegExp(value: string) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function HighlightText({ text, query }: { text: string; query: string }) {
  const trimmed = query.trim();
  if (!trimmed) return <>{text}</>;
  const regex = new RegExp(`(${escapeRegExp(trimmed)})`, "ig");
  const parts = text.split(regex);
  return (
    <>
      {parts.map((part, idx) =>
        part.toLowerCase() === trimmed.toLowerCase() ? (
          <mark key={idx} className="rounded bg-amber-100 px-0.5 font-semibold text-gray-900">
            {part}
          </mark>
        ) : (
          <span key={idx}>{part}</span>
        ),
      )}
    </>
  );
}

function CopyableMetaRow({ label, value }: { label: string; value: string }) {
  const [copied, setCopied] = useState(false);
  const timerRef = useRef<number | null>(null);

  useEffect(() => () => {
    if (timerRef.current !== null) window.clearTimeout(timerRef.current);
  }, []);

  async function handleCopy() {
    try {
      await copyText(value);
      setCopied(true);
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        setCopied(false);
      }, 1500);
    } catch {
      // Clipboard may be unavailable in restricted contexts.
    }
  }

  return (
    <div className="grid grid-cols-[74px_minmax(0,1fr)_auto] items-center gap-2 text-xs">
      <span className="font-medium text-gray-500">{label}</span>
      <code
        className="truncate rounded bg-gray-100 px-2 py-1 font-mono text-[11px] text-gray-800"
        title={value}
      >
        {value || "—"}
      </code>
      <button
        type="button"
        disabled={!value}
        onClick={() => void handleCopy()}
        className="inline-flex items-center gap-1 rounded px-1.5 py-1 text-[11px] font-medium text-blue-700 hover:bg-blue-50 disabled:opacity-40"
      >
        {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
        {copied ? "Copied" : "Copy"}
      </button>
    </div>
  );
}

export function PackageDetailsDisclosure({
  pkg,
  detailsId,
}: {
  pkg: AppPackage;
  detailsId: string;
}) {
  const [expanded, setExpanded] = useState(false);
  const hasValue = Boolean(pkg.type || pkg.href || pkg.sha256);

  if (!hasValue) return null;

  return (
    <div className="space-y-2">
      <button
        type="button"
        aria-expanded={expanded}
        aria-controls={detailsId}
        onClick={() => setExpanded((open) => !open)}
        className="inline-flex items-center gap-1 text-xs font-medium text-blue-700 hover:underline"
      >
        <ChevronRight
          className={"h-3.5 w-3.5 transition-transform" + (expanded ? " rotate-90" : "")}
        />
        {expanded ? "Hide" : "View"} URL, SHA-256 &amp; actr_type
      </button>
      {expanded && (
        <div
          id={detailsId}
          className="space-y-1.5 rounded-lg border border-dashed border-gray-300 bg-white p-2.5"
        >
          <CopyableMetaRow label="actr_type" value={pkg.type} />
          <CopyableMetaRow label="URL" value={pkg.href} />
          <CopyableMetaRow label="SHA-256" value={pkg.sha256 ?? ""} />
        </div>
      )}
    </div>
  );
}

export function PackageCombobox({
  items,
  selected,
  label,
  disabled,
  loading,
  onPick,
}: {
  items: PublishedPackage[];
  selected: AppPackage;
  label: string;
  disabled?: boolean;
  loading?: boolean;
  onPick: (item: PublishedPackage) => void;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [sourceFilter, setSourceFilter] = useState("all");
  const [activeIndex, setActiveIndex] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);

  const sources = useMemo(() => {
    const map = new Map<string, { id: string; name: string; count: number }>();
    for (const item of items) {
      const id = item.source_id || "local";
      const name = item.source_name || "Local";
      const existing = map.get(id);
      if (existing) {
        existing.count += 1;
      } else {
        map.set(id, { id, name, count: 1 });
      }
    }
    return Array.from(map.values()).sort((a, b) => {
      if (a.id === "local") return -1;
      if (b.id === "local") return 1;
      return a.name.localeCompare(b.name);
    });
  }, [items]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return items.filter((item) => {
      const sourceId = item.source_id || "local";
      if (sourceFilter !== "all" && sourceId !== sourceFilter) return false;
      if (!q) return true;
      return (
        item.actr_type.toLowerCase().includes(q) ||
        item.runtime.toLowerCase().includes(q) ||
        (item.source_name || "Local").toLowerCase().includes(q) ||
        item.sha256.toLowerCase().includes(q)
      );
    });
  }, [items, query, sourceFilter]);

  const matchedItem = useMemo(
    () =>
      items.find(
        (item) =>
          (selected.sha256 && item.sha256 === selected.sha256) ||
          (selected.href && item.href === selected.href),
      ) ?? null,
    [items, selected.sha256, selected.href],
  );

  useEffect(() => {
    if (!open) return;
    searchInputRef.current?.focus();
    function handleOutsideClick(event: MouseEvent) {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    }
    document.addEventListener("mousedown", handleOutsideClick);
    return () => document.removeEventListener("mousedown", handleOutsideClick);
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query, sourceFilter, open]);

  function selectOption(item: PublishedPackage) {
    onPick(item);
    setOpen(false);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((idx) => (filtered.length ? (idx + 1) % filtered.length : 0));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((idx) => (filtered.length ? (idx - 1 + filtered.length) % filtered.length : 0));
    } else if (event.key === "Enter") {
      if (filtered[activeIndex]) {
        event.preventDefault();
        selectOption(filtered[activeIndex]);
      }
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
    }
  }

  const hasSelected = Boolean(selected.type || selected.href);

  return (
    <div ref={rootRef} className="relative space-y-1.5">
      <button
        type="button"
        disabled={disabled}
        aria-label={`Select published ${label}`}
        aria-expanded={open}
        aria-haspopup="listbox"
        onClick={() => setOpen((prev) => !prev)}
        className={
          "flex w-full items-center justify-between gap-2 rounded-lg border bg-white px-3 py-2 text-left text-sm transition-colors disabled:opacity-50 " +
          (open ? "border-blue-500 ring-2 ring-blue-100" : "border-gray-300 hover:border-blue-400")
        }
      >
        <div className="min-w-0 flex-1">
          {hasSelected ? (
            <div className="space-y-1">
              <div className="truncate font-mono text-xs font-semibold text-gray-900" title={selected.type || selected.href}>
                {selected.type || selected.href}
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                {matchedItem ? (
                  <>
                    <ManagementStatus tone="neutral">{matchedItem.runtime}</ManagementStatus>
                    <ManagementStatus tone="info">
                      {matchedItem.source_name || "Local"}
                    </ManagementStatus>
                  </>
                ) : (
                  <ManagementStatus tone="neutral">Custom / external package</ManagementStatus>
                )}
              </div>
            </div>
          ) : (
            <span className="text-gray-400">
              {loading
                ? `Loading published ${label}s…`
                : items.length > 0
                  ? `Select a published .actr ${label}…`
                  : `No published ${label}s available`}
            </span>
          )}
        </div>
        <ChevronDown
          className={"h-4 w-4 shrink-0 text-gray-400 transition-transform" + (open ? " rotate-180" : "")}
        />
      </button>

      {open && (
        <div className="z-20 overflow-hidden rounded-lg border border-blue-500 bg-white shadow-lg">
          <div className="flex items-center gap-2 border-b border-gray-200 px-3 py-2">
            <Search className="h-4 w-4 shrink-0 text-gray-400" />
            <input
              ref={searchInputRef}
              type="text"
              aria-label={`Search published ${label}s`}
              placeholder="Filter by actr_type, runtime, publisher, or SHA-256…"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={handleKeyDown}
              className="min-w-0 flex-1 bg-transparent text-sm text-gray-900 placeholder:text-gray-400 focus:outline-none"
            />
            {query && (
              <button
                type="button"
                aria-label="Clear package search"
                onClick={() => {
                  setQuery("");
                  searchInputRef.current?.focus();
                }}
                className="rounded-full p-0.5 text-gray-400 hover:bg-gray-100 hover:text-gray-700"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-gray-200 bg-gray-50 px-3 py-2">
            <div className="flex flex-wrap gap-1">
              <button
                type="button"
                onClick={() => setSourceFilter("all")}
                className={
                  sourceFilter === "all"
                    ? "rounded-full bg-blue-600 px-2.5 py-0.5 text-xs font-medium text-white"
                    : "rounded-full border border-gray-300 bg-white px-2.5 py-0.5 text-xs font-medium text-gray-600 hover:border-blue-400 hover:text-gray-900"
                }
              >
                All ({items.length})
              </button>
              {sources.map((src) => (
                <button
                  key={src.id}
                  type="button"
                  onClick={() => setSourceFilter(src.id)}
                  className={
                    sourceFilter === src.id
                      ? "rounded-full bg-blue-600 px-2.5 py-0.5 text-xs font-medium text-white"
                      : "rounded-full border border-gray-300 bg-white px-2.5 py-0.5 text-xs font-medium text-gray-600 hover:border-blue-400 hover:text-gray-900"
                  }
                >
                  {src.name} ({src.count})
                </button>
              ))}
            </div>
            <span className="text-xs text-gray-500 tabular-nums">
              {filtered.length} / {items.length}
            </span>
          </div>

          <div role="listbox" aria-label={`Published ${label}s`} className="max-h-56 overflow-y-auto p-1">
            {filtered.length > 0 ? (
              filtered.map((item, idx) => {
                const isSelected = selected.sha256 === item.sha256;
                const isActive = idx === activeIndex;
                return (
                  <button
                    key={`${item.source_id ?? "local"}-${item.sha256}`}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onMouseEnter={() => setActiveIndex(idx)}
                    onClick={() => selectOption(item)}
                    className={
                      "flex w-full items-start justify-between gap-2 rounded-md px-2.5 py-2 text-left text-xs transition-colors " +
                      (isSelected
                        ? "bg-blue-50 text-blue-900"
                        : isActive
                          ? "bg-gray-100 text-gray-900"
                          : "text-gray-800 hover:bg-gray-50")
                    }
                  >
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="break-all font-mono font-semibold">
                        <HighlightText text={item.actr_type} query={query} />
                      </div>
                      <div className="flex flex-wrap items-center gap-1.5 text-[11px] text-gray-500">
                        <ManagementStatus tone="neutral">
                          <HighlightText text={item.runtime} query={query} />
                        </ManagementStatus>
                        <ManagementStatus tone="info">
                          <HighlightText text={item.source_name || "Local"} query={query} />
                        </ManagementStatus>
                        <span className="font-mono">sha256:{item.sha256.slice(0, 8)}…</span>
                      </div>
                    </div>
                    {isSelected && <Check className="mt-0.5 h-4 w-4 shrink-0 text-blue-600" />}
                  </button>
                );
              })
            ) : (
              <div className="space-y-2 px-3 py-5 text-center text-xs text-gray-500">
                <p>No matching .actr packages found.</p>
                {(query || sourceFilter !== "all") && (
                  <button
                    type="button"
                    onClick={() => {
                      setQuery("");
                      setSourceFilter("all");
                      searchInputRef.current?.focus();
                    }}
                    className="rounded border border-gray-300 bg-white px-2.5 py-1 font-medium text-gray-700 hover:bg-gray-50"
                  >
                    Reset filters
                  </button>
                )}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
