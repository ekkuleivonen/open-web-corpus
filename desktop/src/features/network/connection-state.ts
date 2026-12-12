import type { NetworkStatus, Target } from "@/lib/control";

export function connectionState(target: Target | null, status: NetworkStatus | undefined, error: unknown) {
  if (!target) return "choose";
  if (error) {
    const message = String(error);
    if (message.includes("control protocol mismatch"))
      return message.includes("update this client") ? "update-app" : "update-peer";
    return target.ssh ? "ssh-error" : "local-error";
  }
  if (!status) return "connecting";
  if (status.confirm) return "confirm";
  if (!status.peer) return target.ssh ? "remote-stopped" : "local-stopped";
  return status.peer.pendingApproval ? "waiting" : "workspace";
}

export function connectionLabel(state: ReturnType<typeof connectionState>) {
  if (state === "workspace" || state === "waiting") return "Connected";
  return state === "connecting" ? "Connecting" : "Disconnected";
}
