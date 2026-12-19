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
};
