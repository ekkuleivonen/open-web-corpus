import { invoke } from "@tauri-apps/api/core";
import { useIsMutating } from "@tanstack/react-query";
import { useEffect } from "react";
import { connectionLabel, type connectionState } from "@/features/network/connection-state";
import { useChangeConnection } from "@/features/network/queries";
import { control, connectionGeneration, type Choices } from "@/lib/control";
import { isMac, useMenuEvents } from "@/lib/native";

type Props = { choices?: Choices; state: ReturnType<typeof connectionState>; blocked: boolean };

export function MenuBar(props: Props) {
  return isMac ? <MacMenuBar {...props} /> : null;
}

function MacMenuBar({ choices, state, blocked }: Props) {
  const change = useChangeConnection();
  const mutations = useIsMutating();
  const busy = blocked || mutations > 0;
  const generation = choices?.generation;
  const status = connectionLabel(state);
  useMenuEvents((id) => {
    if (!choices || busy || generation !== connectionGeneration()) return;
    const [prefix, version, action] = id.split(":");
    if (prefix !== "tray" || version !== String(generation)) return;
    const target = action === "disconnect" ? null : choices.saved[Number(action)]?.target;
    if (target !== undefined) change.mutate(() => control.selectConnection(target));
  });
  useEffect(() => {
    if (generation !== undefined) {
      void invoke("update_menu_bar", { generation, status, busy }).catch(console.error);
    }
  }, [generation, status, busy]);
  return null;
}
