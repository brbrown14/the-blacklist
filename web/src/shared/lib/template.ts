/**
 * `{placeholder}` templates, as used by `config/wording.toml` and the message
 * catalogue. A placeholder with no value is left in place, so a missing value
 * is visible instead of silently producing a wrong sentence.
 */

export type TemplateValues = Record<string, string | number>;

const PLACEHOLDER = /\{([a-z_][a-z0-9_]*)\}/gi;

export function fillTemplate(template: string, values: TemplateValues): string {
  return template.replace(PLACEHOLDER, (match: string, name: string) => {
    if (Object.prototype.hasOwnProperty.call(values, name)) {
      return String(values[name]);
    }
    return match;
  });
}

/** Names of the placeholders a template contains, in order of first appearance. */
export function templatePlaceholders(template: string): string[] {
  const names: string[] = [];
  for (const match of template.matchAll(PLACEHOLDER)) {
    const name = match[1];
    if (name !== undefined && !names.includes(name)) names.push(name);
  }
  return names;
}
