import type { NetworkStatus, Target } from "@/lib/control";

export function connectionState(target: Target | null, status: NetworkStatus | undefined, error: unknown) {
  if (!target) return "choose";
  if (error) {
    const message = String(error);
    if (message.includes("control protocol mismatch"))
      return message.includes("update this client") ? "update-app" : "update-peer";
    return "local-error";
  }
  if (!status) return "connecting";
  if (status.confirm) return "confirm";
  if (!status.peer) return "local-stopped";
  return "workspace";
}

export function connectionLabel(state: ReturnType<typeof connectionState>) {
  if (state === "workspace") return "Running";
  return state === "connecting" ? "Opening…" : "Not running";
}
