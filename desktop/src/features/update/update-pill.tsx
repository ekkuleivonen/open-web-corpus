import { ArrowDownToLine } from "lucide-react";
import { LoadingTiles } from "@/components/loading-progress";
import type { AppUpdateStatus } from "@/lib/control";
import { useAppUpdate } from "@/features/update/use-app-update";

type ViewProps = {
  update: AppUpdateStatus | undefined;
  peerVersion?: string | null;
  applyError?: string | null;
  isApplying?: boolean;
  onCheck: () => void;
  onApply: () => void;
};

const action =
  "-mx-1.5 flex shrink-0 cursor-default items-center gap-1 whitespace-nowrap rounded px-1.5 py-0.5";

export function UpdatePillView({
  update,
  peerVersion,
  applyError,
  isApplying,
  onCheck,
  onApply,
}: ViewProps) {
  if (!update) return null;

  const { currentVersion, latestVersion, state } = update;
  const mismatch = Boolean(peerVersion && peerVersion !== currentVersion);
  const installed = mismatch
    ? `App v${currentVersion} · connected peer v${peerVersion}`
    : `OWC v${currentVersion}`;

  if (latestVersion && (isApplying || state === "applying" || state === "staging")) {
    return (
      <span
        role="status"
        title={installed}
        className="flex shrink-0 items-center gap-1 whitespace-nowrap"
      >
        <LoadingTiles />
        {isApplying || state === "applying"
          ? `Updating to ${latestVersion}…`
          : `Preparing ${latestVersion}…`}
      </span>
    );
  }

  if (state === "reopenNeeded") {
    return (
      <span
        role="alert"
        title={update.error ?? undefined}
        className="shrink-0 whitespace-nowrap text-foreground"
      >
        Quit and reopen to finish
      </span>
    );
  }

  if (applyError || state === "updateFailed") {
    return (
      <button
        type="button"
        onClick={onApply}
        title={applyError ?? update.error ?? undefined}
        className={`${action} text-destructive-foreground hover:bg-destructive/10`}
      >
        Update failed · Try again
      </button>
    );
  }

  if (state === "checkFailed") {
    return (
      <button
        type="button"
        onClick={onCheck}
        title={update.error ?? undefined}
        className={`${action} text-destructive-foreground hover:bg-destructive/10`}
      >
        Update check failed
      </button>
    );
  }

  if (latestVersion && state === "available" && !update.canSelfUpdate) {
    return (
      <span
        title={[installed, update.blockReason].filter(Boolean).join(". ")}
        className="shrink-0 whitespace-nowrap"
      >
        v{latestVersion} available
      </span>
    );
  }

  if (latestVersion && (state === "available" || state === "readyToRestart")) {
    const ready = state === "readyToRestart";
    return (
      <button
        type="button"
        onClick={onApply}
        title={
          ready
            ? `${installed}. v${latestVersion} is ready; restart to finish updating.`
            : `${installed}. Download, verify and install v${latestVersion}.`
        }
        className={`${action} text-foreground hover:bg-foreground/10`}
      >
        <ArrowDownToLine className="size-3" />
        {ready ? "Restart to update" : `Update to ${latestVersion}`}
      </button>
    );
  }

  const checking = state === "checking";
  return (
    <button
      type="button"
      onClick={onCheck}
      disabled={checking}
      aria-busy={checking}
      title={
        checking
          ? `${installed}. Checking for updates…`
          : state === "upToDate"
            ? `${installed} is up to date. Click to check again.`
            : `${installed}. Click to check for updates.`
      }
      className={`${action} hover:bg-foreground/10 hover:text-foreground ${checking ? "animate-pulse" : ""}`}
    >
      v{currentVersion}
      {mismatch && <span className="text-warning-foreground">· peer v{peerVersion}</span>}
    </button>
  );
}

export function UpdatePill({ peerVersion }: { peerVersion?: string | null }) {
  const { data, checkNow, applyUpdate, applyError, isApplying } = useAppUpdate();
  return (
    <UpdatePillView
      update={data}
      peerVersion={peerVersion}
      applyError={applyError}
      isApplying={isApplying}
      onCheck={checkNow}
      onApply={applyUpdate}
    />
  );
}
