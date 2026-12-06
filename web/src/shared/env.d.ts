/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** Project contact address shown on the about, privacy and form pages. */
  readonly VITE_CONTACT_EMAIL?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
