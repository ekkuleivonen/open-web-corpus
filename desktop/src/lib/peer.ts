import { invoke } from "@tauri-apps/api/core";

export type PeerStatus = {
  peerId: string;
  activeCrawls: number;
  reach: string | null;
  connectedPeers: number | null;
  listenAddresses: string[];
};

export type NetworkStatus = {
  network: string;
  peer: PeerStatus | null;
};

export function fetchStatus(): Promise<NetworkStatus> {
  return invoke<NetworkStatus>("status");
}
