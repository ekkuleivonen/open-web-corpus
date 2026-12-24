import { createContext, useContext } from "react";
import { copyText } from "@/lib/native";

export const PeerNames = createContext<(id: string) => string | undefined>(() => undefined);

export function PeerId({ peer, yours }: { peer: string; yours: boolean }) {
  const name = useContext(PeerNames)(peer);
  return (
    <span className="inline-flex flex-wrap items-center gap-x-1.5 gap-y-0.5">
      {yours && name && <span className="font-sans text-[11.5px] font-medium text-foreground">{name}</span>}
      <button className="type-telemetry text-[11px] text-muted-foreground hover:text-foreground hover:underline" title={`Copy peer ID: ${peer}`} onClick={() => copyText(peer)}>
        {peer.slice(0, 8)}…
      </button>
      {yours && <span className="type-tag text-[9.5px] tracking-[0.06em] uppercase text-foreground" title="One of your computers">Yours</span>}
    </span>
  );
}
