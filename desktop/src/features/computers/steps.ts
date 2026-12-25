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

export function handoverProblem(error: unknown) {
  const message = String(error);
  if (!message.includes("--discard")) return null;
  return message.split("Nothing was deleted.")[0].trim() + " Nothing was deleted. Deleting anyway can lose these pages.";
}

export function handoverProgress(step: Step | null) {
  if (step?.step === "resetting") return "Deleting the peer…";
  if (step?.sites) return `Copying pages from ${step.sites} ${step.sites === 1 ? "site" : "sites"}…`;
  return "Checking that another computer has each page…";
}
