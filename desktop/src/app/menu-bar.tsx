import { invoke } from "@tauri-apps/api/core";
import { useEffect } from "react";
import { connectionLabel, type connectionState } from "@/features/network/connection-state";
import { hasTray } from "@/lib/native";

export function MenuBar({ state }: { state: ReturnType<typeof connectionState> }) {
  const status = connectionLabel(state);
  useEffect(() => {
    if (hasTray) void invoke("update_menu_bar", { status }).catch(console.error);
  }, [status]);
  return null;
}
