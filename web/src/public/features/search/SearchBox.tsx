import { keepPreviousData, useQuery } from "@tanstack/react-query";
import {
  useEffect,
  useId,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type ReactElement,
} from "react";

import { SUGGEST_PAGE_SIZE, queryKeys, searchBands } from "@/shared/api/public-queries";
import type { BandSearchItem } from "@/shared/api/types";
import { t, tn } from "@/shared/i18n";
import { list, useDebouncedValue } from "@/shared/lib/misc";
import { LIMITS, isSearchableQuery } from "@/shared/lib/validation";
import { BUTTON_CLASS } from "@/shared/ui/basics";
import { disambiguationText } from "@/shared/ui/Disambiguation";
import { INPUT_CLASS } from "@/shared/ui/form";
import { badgeWording } from "@/shared/wording";

/** Typing pause before a suggestion request is sent (search.md). */
const DEBOUNCE_MS = 250;

export interface SearchBoxProps {
  /** Visible label of the field. */
  label: string;
  initialQuery?: string;
  /** Focus the field on load, on desktop only (pages.md, home). */
  autoFocusDesktop?: boolean;
  /** Called with the trimmed query when the form is submitted. */
  onSubmitQuery: (query: string) => void;
  /** Called when a suggestion is chosen. */
  onSelectBand: (band: BandSearchItem) => void;
  submitLabel?: string;
}

/**
 * Name search with typeahead, as an ARIA combobox: Down/Up move through the
 * suggestions, Enter opens the highlighted band or submits the query, Escape
 * closes the list. Each suggestion carries its disambiguation and its state,
 * so two bands with one name never look like one.
 */
export function SearchBox({
  label,
  initialQuery = "",
  autoFocusDesktop = false,
  onSubmitQuery,
  onSelectBand,
  submitLabel,
}: SearchBoxProps): ReactElement {
  const baseId = useId();
  const inputId = `${baseId}-input`;
  const listId = `${baseId}-list`;
  const hintId = `${baseId}-hint`;
  const inputRef = useRef<HTMLInputElement>(null);

  const [value, setValue] = useState(initialQuery);
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState(-1);

  const debounced = useDebouncedValue(value.trim(), DEBOUNCE_MS);
  const searchable = isSearchableQuery(debounced);

  const suggestions = useQuery({
    queryKey: queryKeys.suggest(debounced),
    queryFn: ({ signal }) => searchBands({ q: debounced, limit: SUGGEST_PAGE_SIZE }, signal),
    enabled: searchable,
    staleTime: 30_000,
    placeholderData: keepPreviousData,
    retry: false,
  });

  const items: readonly BandSearchItem[] = searchable ? list(suggestions.data?.items) : [];
  const showList = open && items.length > 0;

  useEffect(() => {
    setValue(initialQuery);
  }, [initialQuery]);

  useEffect(() => {
    if (!autoFocusDesktop) return;
    if (typeof window.matchMedia !== "function") return;
    if (window.matchMedia("(min-width: 768px) and (pointer: fine)").matches) {
      inputRef.current?.focus();
    }
  }, [autoFocusDesktop]);

  useEffect(() => {
    setActiveIndex(-1);
  }, [debounced]);

  const choose = (band: BandSearchItem): void => {
    setOpen(false);
    setActiveIndex(-1);
    onSelectBand(band);
  };

  const onSubmit = (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const active = showList ? items[activeIndex] : undefined;
    if (active) {
      choose(active);
      return;
    }
    const query = value.trim();
    if (!isSearchableQuery(query)) {
      inputRef.current?.focus();
      return;
    }
    setOpen(false);
    onSubmitQuery(query);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>): void => {
    switch (event.key) {
      case "ArrowDown":
        if (items.length === 0) return;
        event.preventDefault();
        setOpen(true);
        setActiveIndex((index) => (index + 1) % items.length);
        break;
      case "ArrowUp":
        if (items.length === 0) return;
        event.preventDefault();
        setOpen(true);
        setActiveIndex((index) => (index <= 0 ? items.length - 1 : index - 1));
        break;
      case "Escape":
        if (showList) {
          event.preventDefault();
          setOpen(false);
          setActiveIndex(-1);
        }
        break;
      default:
        break;
    }
  };

  const optionId = (index: number): string => `${baseId}-option-${index}`;
  const tooShort = value.trim().length > 0 && !isSearchableQuery(value.trim());

  return (
    <form role="search" onSubmit={onSubmit} className="w-full">
      <label htmlFor={inputId} className="mb-1 block text-sm font-semibold text-ink">
        {label}
      </label>
      <div className="relative">
        <div className="flex gap-2">
          <input
            ref={inputRef}
            id={inputId}
            type="text"
            inputMode="search"
            enterKeyHint="search"
            role="combobox"
            aria-autocomplete="list"
            aria-expanded={showList}
            aria-controls={listId}
            aria-activedescendant={showList && activeIndex >= 0 ? optionId(activeIndex) : undefined}
            aria-describedby={hintId}
            autoComplete="off"
            autoCapitalize="none"
            spellCheck={false}
            maxLength={LIMITS.searchMax}
            value={value}
            onChange={(event) => {
              setValue(event.target.value);
              setOpen(true);
            }}
            onFocus={() => setOpen(true)}
            onBlur={() => setOpen(false)}
            onKeyDown={onKeyDown}
            className={INPUT_CLASS}
          />
          <button type="submit" className={BUTTON_CLASS}>
            {submitLabel ?? t("search.submit")}
          </button>
        </div>
        <ul
          id={listId}
          role="listbox"
          aria-label={t("search.suggestions")}
          hidden={!showList}
          className="absolute left-0 right-0 top-full z-10 mt-1 max-h-96 overflow-y-auto rounded-sm border border-line-strong bg-panel shadow-md"
        >
          {showList
            ? items.map((band, index) => {
                const badge = badgeWording(band.analysis_state, band.tier);
                const active = index === activeIndex;
                return (
                  <li
                    key={band.id}
                    id={optionId(index)}
                    role="option"
                    aria-selected={active}
                    // Keep focus in the field; choose on click.
                    onMouseDown={(event) => event.preventDefault()}
                    onClick={() => choose(band)}
                    onMouseEnter={() => setActiveIndex(index)}
                    className={[
                      "cursor-pointer border-b border-line px-3 py-2 last:border-b-0",
                      active ? "bg-paper outline-2 -outline-offset-2 outline-focus" : "",
                    ].join(" ")}
                  >
                    <span className="block font-semibold text-ink" dir="auto">
                      {band.name}
                    </span>
                    <span className="block text-sm text-muted">
                      {disambiguationText({
                        country: band.country,
                        beginYear: band.begin_year,
                        endYear: band.end_year,
                        descriptor: band.disambiguation,
                      })}
                    </span>
                    <span className="block text-sm text-muted">{badge.label}</span>
                  </li>
                );
              })
            : null}
        </ul>
      </div>
      <p id={hintId} className="mt-1 text-sm text-muted">
        {tooShort ? t("search.tooShort", { min: LIMITS.searchMin }) : t("search.hint")}
      </p>
      <p role="status" className="sr-only">
        {showList
          ? tn(items.length, "search.suggestionCountOne", "search.suggestionCountOther")
          : ""}
      </p>
    </form>
  );
}
