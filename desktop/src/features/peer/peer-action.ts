import { createContext } from "react";

export type PeerAction = "start" | "stop" | "restart";
export const RunPeerAction = createContext<(action: PeerAction) => void>(() => {});
