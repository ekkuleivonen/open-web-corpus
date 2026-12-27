import { useEffect, useEffectEvent, useRef } from "react";
import { refusals, waiting } from "@/features/computers/list";
import { handoverProblem } from "@/features/computers/steps";
import { useChangeConnection, useChoices } from "@/features/network/queries";
import { effectivePeerLock } from "@/features/peer/peer-lock";
import { control, type PeerStatus } from "@/lib/control";
import { useStore } from "@/lib/store";

const RETRY_MS = 30_000;

export function useWaitingComputers(peer?: PeerStatus | null) {
  const saved = useChoices().data?.saved ?? [];
  const change = useChangeConnection();
  const busy = useRef(false);
  const next = useRef(0);
  const refused = useStore(refusals);
  const blocked = Boolean(peer?.solo || effectivePeerLock(peer));
  const list = blocked ? [] : waiting(saved).filter(({ target }) => refused[target.ssh!]?.discard !== false);
  const some = list.length > 0;

  const tryNext = useEffectEvent(async () => {
    if (busy.current || !list.length) return;
    busy.current = true;
    const { target, pending } = list[next.current++ % list.length];
    const ssh = target.ssh!;
    const discard = refused[ssh]?.discard ?? false;
    try {
      const review = await control.reviewComputer(ssh);
      if (pending === "remove" && !review.peer) {
        await change.mutateAsync(() => control.forgetComputer(ssh));
        return;
      }
      const added = await change.mutateAsync(() =>
        control.addComputer(ssh, discard ? { ...review, discard } : review, review.direction === "ask" ? "mine" : null),
      );
      const peerId = added.saved.find((connection) => connection.target.ssh === ssh)?.peerId;
      if (pending === "remove" && peerId) {
        await change.mutateAsync(() => control.markComputers(peerId, "remove"));
        await change.mutateAsync(() => control.removeComputer(peerId, ssh, discard));
      }
      const { [ssh]: _, ...others } = refusals.get();
      refusals.set(others);
    } catch (error) {
      const reason = handoverProblem(error);
      if (reason) refusals.set({ ...refusals.get(), [ssh]: { reason, discard: false } });
    } finally {
      busy.current = false;
    }
  });

  useEffect(() => {
    if (!some) return;
    void tryNext();
    const timer = setInterval(() => void tryNext(), RETRY_MS);
    return () => clearInterval(timer);
  }, [some]);
}
