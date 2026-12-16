import { createContext, useContext } from "react";
import { copyText } from "@/lib/native";

export const PeerNames = createContext<(id: string) => string | undefined>(() => undefined);

export function PeerId({ peer, yours }: { peer: string; yours: boolean }) {
  const name = useContext(PeerNames)(peer);
  return (
    <span className="inline-flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
      {yours && name && <span>{name}</span>}
      <button className="font-mono hover:underline" title={`Copy peer ID: ${peer}`} onClick={() => copyText(peer)}>
        {peer.slice(0, 8)}…
      </button>
      {yours && <span className="rounded bg-info/10 px-1.5 font-sans text-[10px] font-medium text-info-foreground" title="A peer in your fleet">Yours</span>}
    </span>
  );
}
