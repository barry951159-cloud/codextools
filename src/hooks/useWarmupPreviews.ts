import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { AccountRow } from "../components/accounts/types";

export type WarmupPreview = {
  date: string;
  completedTime: string | null;
  durationMs: number | null;
  model: string | null;
  svg: string | null;
  failedAt?: string | null;
  lastError?: string | null;
};

export function useWarmupPreviews(rows: AccountRow[]) {
  const [previews, setPreviews] = useState(() => new Map<string, WarmupPreview | null>());

  useEffect(() => {
    const subscription = listen<[string, WarmupPreview]>(
      "account-warmup-preview",
      ({ payload: [key, preview] }) => {
        setPreviews(current => new Map(current).set(key, preview));
      },
    ).catch(error => console.warn("account-warmup-preview", error));
    return () => { void subscription.then(unlisten => unlisten?.()); };
  }, []);

  useEffect(() => {
    const keys = rows.map(row => row.id);
    const accountKeys = keys.filter(key => !previews.has(key));
    if (!accountKeys.length && keys.length === previews.size) return;

    let disposed = false;
    const load = async () => {
      const saved: Record<string, WarmupPreview> = accountKeys.length
        ? await invoke("get_account_warmup_previews", { accountKeys })
        : {};
      if (disposed) return;
      setPreviews(current =>
        new Map(keys.map(key => [key, current.get(key) ?? saved[key] ?? null])),
      );
    };
    void load().catch(error => console.warn("get_account_warmup_previews", error));
    return () => { disposed = true; };
  }, [rows, previews]);

  return previews;
}
