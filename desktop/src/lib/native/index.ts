import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Menu } from "@tauri-apps/api/menu";
import { useEffect, useEffectEvent } from "react";
import { connectionGeneration } from "@/lib/control";

export const isMac = navigator.userAgent.includes("Mac");
export const isWindows = navigator.userAgent.includes("Windows");
export const hasTray = isMac || isWindows;

export function shortcut(key: string) {
  if (key === "↩") return isMac ? "⌘↩" : "Ctrl+Enter";
  return isMac ? `⌘${key}` : `Ctrl+${key}`;
}

export function useMenuEvents(handle: (id: string) => void) {
  const onEvent = useEffectEvent(handle);

  useEffect(() => {
    const unlisten = listen<string>("menu", (event) => onEvent(event.payload));
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);
}

export type ContextMenuItem = { label: string; action: () => void; enabled?: boolean } | "separator";

let openMenu: Menu | null = null;

export async function showContextMenu(items: ContextMenuItem[]) {
  const generation = connectionGeneration();
  const previous = openMenu;
  openMenu = null;
  await previous?.close();
  const menu = await Menu.new({
    items: items.map((item) =>
      item === "separator"
        ? { item: "Separator" as const }
        : {
            text: item.label,
            enabled: item.enabled ?? true,
            action: () => {
              if (connectionGeneration() === generation) item.action();
            },
          },
    ),
  });
  openMenu = menu;
  await menu.popup();
}

export function exportCsv(name: string, contents: string) {
  return invoke<boolean>("export_csv", { name, contents });
}

export function copyText(text: string) {
  void navigator.clipboard.writeText(text);
}
