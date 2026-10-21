export interface DownloadOptions {
  hf?: boolean;
  sizeBytes?: number;
  fetchImpl?: typeof fetch;
  timeoutMs?: number;
}
export declare function download(url: string, dest: string, expected: string, opts?: DownloadOptions): Promise<void>;
