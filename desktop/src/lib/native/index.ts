import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { save } from "@tauri-apps/plugin-dialog";
import { Menu, MenuItem, PredefinedMenuItem } from "@tauri-apps/api/menu";
import { useEffect, useRef } from "react";

export const isMac = navigator.userAgent.includes("Mac");

export type MenuCommand =
  | "go-query"
  | "go-crawls"
  | "go-peers"
  | "go-requests"
  | "go-removals"
  | "go-members"
  | "go-record"
  | "refresh"
  | "new-crawl";

export function useMenuCommands(handle: (command: MenuCommand) => void) {
  const handler = useRef(handle);
  handler.current = handle;

  useEffect(() => {
    const unlisten = listen<MenuCommand>("menu", (event) => handler.current(event.payload));
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);
}

export type ContextMenuItem = { label: string; action: () => void; enabled?: boolean } | "separator";

export async function showContextMenu(items: ContextMenuItem[]) {
  const built = await Promise.all(
    items.map((item) =>
      item === "separator"
        ? PredefinedMenuItem.new({ item: "Separator" })
        : MenuItem.new({ text: item.label, enabled: item.enabled ?? true, action: item.action }),
    ),
  );
  const menu = await Menu.new({ items: built });
  await menu.popup();
}

export async function saveTextFile(suggestedName: string, contents: string) {
  const path = await save({ defaultPath: suggestedName, filters: [{ name: "CSV", extensions: ["csv"] }] });
  if (!path) return false;
  await invoke("write_text_file", { path, contents });
  return true;
}

export function copyText(text: string) {
  void navigator.clipboard.writeText(text);
}
