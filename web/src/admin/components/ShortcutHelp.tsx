import type { ReactElement } from "react";

import { formatKeys, type ShortcutBinding } from "../lib/shortcuts";
import { Dialog } from "./Dialog";
import { Kbd } from "./ui";

/** The `?` help: the shortcut table of the current screen. */
export function ShortcutHelp({
  open,
  onClose,
  title,
  bindings,
  note,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  bindings: readonly ShortcutBinding<string>[];
  note?: string;
}): ReactElement | null {
  return (
    <Dialog open={open} onClose={onClose} title={title}>
      <table className="bb-table">
        <thead>
          <tr>
            <th scope="col">Key</th>
            <th scope="col">Action</th>
          </tr>
        </thead>
        <tbody>
          {bindings.map((binding) => (
            <tr key={binding.action}>
              <td>
                {binding.keys.map((key, index) => (
                  <span key={`${key}-${index}`}>
                    {index > 0 ? " then " : ""}
                    <Kbd>{key}</Kbd>
                  </span>
                ))}
                <span className="sr-only">{formatKeys(binding.keys)}</span>
              </td>
              <td>{binding.label}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {note ? <p className="mt-3 text-slate-700">{note}</p> : null}
    </Dialog>
  );
}

/** An inline row of key hints for a screen's footer. */
export function ShortcutLegend({
  bindings,
}: {
  bindings: readonly ShortcutBinding<string>[];
}): ReactElement {
  return (
    <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-slate-700">
      <span className="font-semibold">Keys:</span>
      {bindings.map((binding) => (
        <span key={binding.action}>
          {binding.keys.map((key, index) => (
            <span key={`${key}-${index}`}>
              {index > 0 ? " " : ""}
              <Kbd>{key}</Kbd>
            </span>
          ))}{" "}
          {binding.label}
        </span>
      ))}
    </p>
  );
}
