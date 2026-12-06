/**
 * Tabs following the WAI-ARIA tabs pattern with automatic activation:
 * Left/Right move between tabs, Home/End jump to the first/last, and only
 * the active tab is in the tab order. Written in-repo because the fixed
 * dependency set has no Radix primitives.
 */
import { useRef, type KeyboardEvent, type ReactElement, type ReactNode } from "react";

export interface TabItem<Id extends string> {
  id: Id;
  label: string;
}

export interface TabListProps<Id extends string> {
  /** Prefix for the DOM ids of tabs and panels; unique per page. */
  idPrefix: string;
  /** Accessible name of the tab list. */
  label: string;
  tabs: readonly TabItem<Id>[];
  active: Id;
  onChange: (id: Id) => void;
}

export function tabDomId(idPrefix: string, id: string): string {
  return `${idPrefix}-tab-${id}`;
}

export function panelDomId(idPrefix: string, id: string): string {
  return `${idPrefix}-panel-${id}`;
}

export function TabList<Id extends string>({
  idPrefix,
  label,
  tabs,
  active,
  onChange,
}: TabListProps<Id>): ReactElement {
  const buttons = useRef<Map<string, HTMLButtonElement>>(new Map());

  const select = (index: number): void => {
    const count = tabs.length;
    if (count === 0) return;
    const next = tabs[((index % count) + count) % count];
    if (!next) return;
    onChange(next.id);
    buttons.current.get(next.id)?.focus();
  };

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number): void => {
    switch (event.key) {
      case "ArrowRight":
        event.preventDefault();
        select(index + 1);
        break;
      case "ArrowLeft":
        event.preventDefault();
        select(index - 1);
        break;
      case "Home":
        event.preventDefault();
        select(0);
        break;
      case "End":
        event.preventDefault();
        select(tabs.length - 1);
        break;
      default:
        break;
    }
  };

  return (
    <div
      role="tablist"
      aria-label={label}
      className="flex flex-wrap gap-x-1 gap-y-1 border-b border-line"
    >
      {tabs.map((tab, index) => {
        const selected = tab.id === active;
        return (
          <button
            key={tab.id}
            type="button"
            role="tab"
            id={tabDomId(idPrefix, tab.id)}
            aria-selected={selected}
            aria-controls={panelDomId(idPrefix, tab.id)}
            tabIndex={selected ? 0 : -1}
            ref={(element) => {
              if (element) {
                buttons.current.set(tab.id, element);
              } else {
                buttons.current.delete(tab.id);
              }
            }}
            onClick={() => onChange(tab.id)}
            onKeyDown={(event) => onKeyDown(event, index)}
            className={[
              "-mb-px border-b-2 px-3 py-2 text-sm font-semibold",
              selected
                ? "border-ink text-ink"
                : "border-transparent text-muted hover:border-line-strong hover:text-ink",
            ].join(" ")}
          >
            {tab.label}
          </button>
        );
      })}
    </div>
  );
}

export interface TabPanelProps {
  idPrefix: string;
  id: string;
  children: ReactNode;
}

/** The panel of the active tab. Render it only for the active tab. */
export function TabPanel({ idPrefix, id, children }: TabPanelProps): ReactElement {
  return (
    <div
      role="tabpanel"
      id={panelDomId(idPrefix, id)}
      aria-labelledby={tabDomId(idPrefix, id)}
      tabIndex={0}
      className="pt-5"
    >
      {children}
    </div>
  );
}
