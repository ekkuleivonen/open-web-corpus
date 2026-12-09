import { listen } from "@tauri-apps/api/event";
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

export function copyText(text: string) {
  void navigator.clipboard.writeText(text);
}
