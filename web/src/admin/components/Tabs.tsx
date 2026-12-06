import { useId, useRef, type KeyboardEvent, type ReactElement, type ReactNode } from "react";

import { cx } from "./ui";

export interface TabDef<K extends string> {
  key: K;
  label: string;
  /** Shown as a key hint next to the label, e.g. "1". */
  shortcut?: string;
}

/**
 * Tabs following the WAI-ARIA pattern: arrow keys move between tabs, Home and
 * End jump, only the selected tab is in the tab order.
 */
export function Tabs<K extends string>({
  tabs,
  selected,
  onSelect,
  label,
  children,
}: {
  tabs: readonly TabDef<K>[];
  selected: K;
  onSelect: (key: K) => void;
  /** Accessible name of the tab list. */
  label: string;
  /** The selected tab's panel content. */
  children: ReactNode;
}): ReactElement {
  const baseId = useId();
  const listRef = useRef<HTMLDivElement | null>(null);

  function focusTab(index: number): void {
    const tab = tabs[index];
    if (tab === undefined) return;
    onSelect(tab.key);
    const button = listRef.current?.querySelector<HTMLButtonElement>(`[data-tab-index="${index}"]`);
    button?.focus();
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>): void {
    const current = tabs.findIndex((t) => t.key === selected);
    if (current === -1) return;
    if (event.key === "ArrowRight") {
      event.preventDefault();
      focusTab((current + 1) % tabs.length);
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      focusTab((current - 1 + tabs.length) % tabs.length);
    } else if (event.key === "Home") {
      event.preventDefault();
      focusTab(0);
    } else if (event.key === "End") {
      event.preventDefault();
      focusTab(tabs.length - 1);
    }
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div
        ref={listRef}
        role="tablist"
        aria-label={label}
        onKeyDown={onKeyDown}
        className="flex gap-1 border-b border-slate-300"
      >
        {tabs.map((tab, index) => {
          const isSelected = tab.key === selected;
          return (
            <button
              key={tab.key}
              type="button"
              role="tab"
              id={`${baseId}-tab-${tab.key}`}
              aria-selected={isSelected}
              aria-controls={`${baseId}-panel`}
              tabIndex={isSelected ? 0 : -1}
              data-tab-index={index}
              onClick={() => {
                onSelect(tab.key);
              }}
              className={cx(
                "-mb-px rounded-t border px-3 py-1.5 text-sm",
                isSelected
                  ? "border-slate-300 border-b-white bg-white font-semibold underline decoration-2 underline-offset-4"
                  : "border-transparent text-slate-700 hover:bg-slate-100",
              )}
            >
              {tab.label}
              {tab.shortcut ? (
                <span className="ml-1.5 text-xs text-slate-500" aria-hidden="true">
                  {tab.shortcut}
                </span>
              ) : null}
            </button>
          );
        })}
      </div>
      <div
        role="tabpanel"
        id={`${baseId}-panel`}
        aria-labelledby={`${baseId}-tab-${selected}`}
        tabIndex={0}
        className="min-h-0 flex-1 overflow-auto bg-white p-3"
      >
        {children}
      </div>
    </div>
  );
}
