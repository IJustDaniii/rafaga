import { invoke } from "@tauri-apps/api/core";

export type Status = "queued" | "connecting" | "downloading" | "paused" | "finished" | "failed";
export type Level = "green" | "yellow" | "red";
export type Outcome = "ok" | "skipped" | "warning" | "danger";
export type CheckId = "defender" | "virusTotal" | "fileType" | "archive" | "signature" | "yara";
export type Category = "video" | "audio" | "image" | "document" | "archive" | "program";

export type Bottleneck = "line" | "perConnection" | "refused" | "singleConnection";

export interface Report {
  level: Level;
  summary: string;
  checks: { id: CheckId; outcome: Outcome; detail: string; link?: string }[];
  unknownToVirustotal: boolean;
}

export type Analysis =
  | { state: "scanning" }
  | { state: "uploading"; report: Report }
  | { state: "done"; report: Report; quarantined: boolean };

export interface Download {
  id: number;
  url: string;
  fileName: string;
  path: string | null;
  status: Status;
  total: number | null;
  downloaded: number;
  speed: number;
  etaSeconds: number | null;
  connections: number;
  bottleneck: Bottleneck | null;
  segments: number[];
  resumable: boolean;
  error: string | null;
  warning: string | null;
  sha256: string | null;
  /** Cuándo volverá a intentarse sola, en milisegundos. */
  retryAt: number | null;
  /** Conjunto del que es una parte. */
  group: number | null;
  annotation: Analysis | null;
}

/** Un archivo encontrado detrás de un enlace. */
export interface Found {
  url: string;
  name: string;
  size: number | null;
}

/** Una parte que ya estaba en el PC. */
export interface LocalFile {
  path: string;
  name: string;
  size: number;
}

/** Varias partes que se descargan juntas y se unen al acabar. */
export interface PartSet {
  id: number;
  name: string;
  dir: string;
  partsDir: string;
  /** Con `path`, la parte ya estaba en el PC y no tiene descarga. */
  parts: { id: number; name: string; path: string | null; size: number }[];
  phase: "downloading" | "joining" | "done" | "password" | "failed" | "blocked";
  error: string | null;
  notice: string | null;
  path: string | null;
  createdAt: number;
  finishedAt: number | null;
  joined: number;
  total: number;
  annotation: Analysis | null;
}

export interface Prefs {
  downloads: {
    downloadDir: string;
    connections: number;
    autoConnections: boolean;
    maxConcurrent: number;
    speedLimit: number;
    segmentThreshold: number;
    foldersByType: Partial<Record<Category, string>>;
  };
  scan: {
    defender: boolean;
    virustotal: boolean;
    fileType: boolean;
    archives: boolean;
    signature: boolean;
    yara: boolean;
    markOfTheWeb: boolean;
  };
  runInBackground: boolean;
  showOnBrowserDownload: boolean;
  checkUpdates: boolean;
}

export type Phase =
  | "offline"
  | "awaiting"
  | "pending"
  | "active"
  | "done"
  | "rejected"
  | "failed"
  | "cancelled";

export interface Transfer {
  id: string;
  direction: "out" | "in";
  peer: string;
  peerName: string;
  name: string;
  size: number;
  done: number;
  speed: number;
  phase: Phase;
  relay: boolean;
  error: string | null;
  created: number;
  finished: number | null;
}

export interface Contact {
  id: string;
  name: string;
  connected: boolean;
}

export interface ShareState {
  name: string;
  contacts: Contact[];
  transfers: Transfer[];
  running: boolean;
}

export interface UpdateInfo {
  current: string;
  latest: string;
  newer: boolean;
  url: string;
}

export interface ExtensionFolder {
  path: string;
  browsers: string[];
  version: string | null;
  outdated: boolean;
}

export interface ExtensionStatus {
  bundled: string;
  folders: ExtensionFolder[];
}

export const api = {
  list: () => invoke<Download[]>("list"),
  add: (url: string, dir: string | null) => invoke<Download>("add", { url, dir }),
  pause: (id: number) => invoke("pause", { id }),
  resume: (id: number) => invoke("resume", { id }),
  remove: (id: number) => invoke("remove", { id }),
  clearFinished: () => invoke("clear_finished"),
  openFile: (id: number) => invoke("open_file", { id }),
  openFolder: (id: number) => invoke("open_folder", { id }),
  openReport: (id: number) => invoke("open_report", { id }),
  openRules: () => invoke("open_rules"),
  rescan: (id: number) => invoke("rescan", { id }),
  upload: (id: number) => invoke("upload", { id }),
  isolate: (id: number) => invoke("isolate", { id }),
  prefs: () => invoke<Prefs>("prefs"),
  setPrefs: (prefs: Prefs) => invoke<Prefs>("set_prefs", { prefs }),
  hasKey: () => invoke<boolean>("has_key"),
  setKey: (key: string) => invoke("set_key", { key }),
  browsers: () => invoke<string[]>("browsers"),
  connectBrowsers: () => invoke<string[]>("connect_browsers"),
  version: () => invoke<string>("version"),
  updateStatus: () => invoke<UpdateInfo | null>("update_status"),
  checkUpdate: () => invoke<UpdateInfo>("check_update"),
  openUpdate: () => invoke("open_update"),
  extensionStatus: () => invoke<ExtensionStatus>("extension_status"),
  extensionUpdate: () => invoke<ExtensionStatus>("extension_update"),
  hasGithubToken: () => invoke<boolean>("has_github_token"),
  setGithubToken: (token: string) => invoke("set_github_token", { token }),
  shareState: () => invoke<ShareState>("share_state"),
  shareSetName: (name: string) => invoke("share_set_name", { name }),
  shareInvite: () => invoke<string>("share_invite"),
  shareJoin: (code: string) => invoke<Contact>("share_join", { code }),
  shareRemove: (id: string) => invoke("share_remove", { id }),
  shareSend: (peer: string, path: string) => invoke<string>("share_send", { peer, path }),
  shareAnswer: (id: string, accept: boolean) => invoke("share_answer", { id, accept }),
  shareCancel: (id: string) => invoke("share_cancel", { id }),
  shareClear: () => invoke("share_clear"),
  partsState: () => invoke<PartSet[]>("parts_state"),
  partsInspect: (url: string) => invoke<Found[]>("parts_inspect", { url }),
  partsLocal: (paths: string[]) => invoke<LocalFile[]>("parts_local", { paths }),
  partsTitle: (names: string[]) => invoke<string>("parts_title", { names }),
  partsCreate: (
    links: Found[],
    files: string[],
    name: string,
    dir: string | null,
    password: string | null,
  ) => invoke<PartSet>("parts_create", { links, files, name, dir, password }),
  partsAdd: (id: number, links: Found[], files: string[]) =>
    invoke("parts_add", { id, links, files }),
  partsSetPassword: (id: number, password: string) =>
    invoke("parts_set_password", { id, password }),
  partsPause: (id: number) => invoke("parts_pause", { id }),
  partsResume: (id: number) => invoke("parts_resume", { id }),
  partsRetry: (id: number) => invoke("parts_retry", { id }),
  partsRedownload: (id: number, part: number) => invoke("parts_redownload", { id, part }),
  partsRemove: (id: number) => invoke("parts_remove", { id }),
  partsDelete: (id: number) => invoke("parts_delete", { id }),
  partsRescan: (id: number) => invoke("parts_rescan", { id }),
  partsOpen: (id: number) => invoke("parts_open", { id }),
};
