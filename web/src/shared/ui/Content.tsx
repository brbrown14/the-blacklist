/**
 * Renderer for the hand-written policy texts (methodology, corrections,
 * privacy, …). The texts live as structured, translatable data in
 * `shared/i18n/content`; this turns them into headings, paragraphs, lists
 * and tables. Text only: no HTML is ever interpreted.
 */
import type { ReactElement } from "react";

import { t } from "../i18n";
import { LINK_CLASS } from "./basics";

export type ContentBlock =
  | { kind: "p"; text: string }
  | { kind: "ul"; items: readonly string[] }
  | { kind: "ol"; items: readonly string[] }
  | { kind: "note"; text: string }
  | {
      kind: "table";
      caption: string;
      head: readonly string[];
      rows: readonly (readonly string[])[];
    };

export interface ContentSection {
  /** Anchor id, unique on the page. */
  id: string;
  heading: string;
  blocks: readonly ContentBlock[];
}

export interface ContentBlocksProps {
  blocks: readonly ContentBlock[];
}

export function ContentBlocks({ blocks }: ContentBlocksProps): ReactElement {
  return (
    <>
      {blocks.map((block, index) => {
        const key = `${block.kind}-${index}`;
        switch (block.kind) {
          case "p":
            return (
              <p key={key} className="mb-3 leading-relaxed">
                {block.text}
              </p>
            );
          case "note":
            return (
              <p key={key} className="mb-3 border-l-4 border-line-strong pl-3 text-sm text-muted">
                {block.text}
              </p>
            );
          case "ul":
            return (
              <ul key={key} className="mb-3 list-disc space-y-1 pl-6 leading-relaxed">
                {block.items.map((item, i) => (
                  <li key={i}>{item}</li>
                ))}
              </ul>
            );
          case "ol":
            return (
              <ol key={key} className="mb-3 list-decimal space-y-1 pl-6 leading-relaxed">
                {block.items.map((item, i) => (
                  <li key={i}>{item}</li>
                ))}
              </ol>
            );
          case "table":
            return (
              <div key={key} className="mb-4 overflow-x-auto">
                <table className="w-full border-collapse text-left text-sm">
                  <caption className="mb-1 text-left text-sm font-semibold">
                    {block.caption}
                  </caption>
                  <thead>
                    <tr>
                      {block.head.map((cell, i) => (
                        <th
                          key={i}
                          scope="col"
                          className="border-b-2 border-line-strong px-2 py-1.5"
                        >
                          {cell}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {block.rows.map((row, r) => (
                      <tr key={r} className="align-top">
                        {row.map((cell, c) =>
                          c === 0 ? (
                            <th
                              key={c}
                              scope="row"
                              className="border-b border-line px-2 py-1.5 font-semibold"
                            >
                              {cell}
                            </th>
                          ) : (
                            <td key={c} className="border-b border-line px-2 py-1.5">
                              {cell}
                            </td>
                          ),
                        )}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            );
        }
      })}
    </>
  );
}

export interface ContentSectionsProps {
  sections: readonly ContentSection[];
  /** Show an "On this page" list of the section headings. */
  contents?: boolean;
}

export function ContentSections({ sections, contents = true }: ContentSectionsProps): ReactElement {
  return (
    <>
      {contents && sections.length > 2 ? (
        <nav
          aria-label={t("content.onThisPage")}
          className="mb-8 rounded-sm border border-line p-4"
        >
          <h2 className="mb-2 text-sm font-semibold">{t("content.onThisPage")}</h2>
          <ol className="list-decimal space-y-1 pl-5 text-sm">
            {sections.map((section) => (
              <li key={section.id}>
                <a href={`#${section.id}`} className={LINK_CLASS}>
                  {section.heading}
                </a>
              </li>
            ))}
          </ol>
        </nav>
      ) : null}
      {sections.map((section) => (
        <section key={section.id} aria-labelledby={`${section.id}-h`} className="mb-8">
          <h2
            id={section.id}
            tabIndex={-1}
            className="mb-3 scroll-mt-4 font-serif text-xl font-semibold"
          >
            <span id={`${section.id}-h`}>{section.heading}</span>
          </h2>
          <ContentBlocks blocks={section.blocks} />
        </section>
      ))}
    </>
  );
}
