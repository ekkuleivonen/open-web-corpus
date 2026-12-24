import { useEffect, useEffectEvent, useRef } from "react";
import { waiting } from "@/features/computers/list";
import { useChangeConnection, useChoices } from "@/features/network/queries";
import { control } from "@/lib/control";

const RETRY_MS = 30_000;

export function useWaitingComputers() {
  const saved = useChoices().data?.saved ?? [];
  const change = useChangeConnection();
  const busy = useRef(false);
  const next = useRef(0);
  const some = waiting(saved).length > 0;

  const tryNext = useEffectEvent(async () => {
    const list = waiting(saved);
    if (busy.current || !list.length) return;
    busy.current = true;
    const { target, pending } = list[next.current++ % list.length];
    const ssh = target.ssh!;
    try {
      const review = await control.reviewComputer(ssh);
      if (pending === "remove" && !review.peer) {
        await change.mutateAsync(() => control.forgetComputer(ssh));
        return;
      }
      const added = await change.mutateAsync(() =>
        control.addComputer(ssh, review, review.direction === "ask" ? "mine" : null),
      );
      const peerId = added.saved.find((connection) => connection.target.ssh === ssh)?.peerId;
      if (pending === "remove" && peerId) {
        await change.mutateAsync(() => control.markComputers(peerId, "remove"));
        await change.mutateAsync(() => control.removeComputer(peerId, ssh, false));
      }
    } catch {
      return;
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
