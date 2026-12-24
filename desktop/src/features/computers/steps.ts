import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

export type Step = { ssh: string; step: string; sites?: number };

export function useStep(ssh: string | null, active: boolean) {
  const [step, setStep] = useState<Step | null>(null);
  useEffect(() => {
    if (!active) return;
    setStep(null);
    let on = true;
    const stop = listen<Step>("computer-step", ({ payload }) => {
      if (on && payload.ssh === ssh) setStep(payload);
    }).catch(() => () => {});
    return () => {
      on = false;
      void stop.then((unlisten) => unlisten());
    };
  }, [ssh, active]);
  return step;
}
