import { ArrowLeft } from "lucide-react";
import { useContext, useState } from "react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { LogsScreen } from "@/features/logs/logs-screen";
import { DeletePeer, Heading, JoinNetwork, SetupColumn, StartAfresh } from "@/features/network/setup";
import { useBrowserSandbox, useReinstallBrowser } from "@/features/peer/peer-lock";
import { RunPeerAction } from "@/features/peer/peer-action";
import { useAppUpdate } from "@/features/update/use-app-update";
import type { BrowserCheck, PeerLock, PeerStatus } from "@/lib/control";

type SubView = "lock" | "logs" | "settings" | "join" | "afresh" | "delete";

export function LockedPage({
  lock,
  peer,
  browser,
  generation,
  network,
}: {
  lock: PeerLock;
  peer: PeerStatus;
  browser: BrowserCheck | null | undefined;
  generation: number;
  network: string;
}) {
  const [view, setView] = useState<SubView>("lock");
  const sandbox = useBrowserSandbox(generation);
  const reinstall = useReinstallBrowser(generation);

  if (view === "logs") {
    return (
      <OverlayShell onBack={() => setView("lock")}>
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <LogsScreen />
        </div>
      </OverlayShell>
    );
  }

  if (view === "join") {
    const removed = lock.reason === "removedFromNetwork";
    return (
      <OverlayShell onBack={() => setView("lock")}>
        <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,12vh,7rem)]">
          <SetupColumn>
            <JoinNetwork
              generation={generation}
              removed={removed}
              leave={() => setView("lock")}
              joined={() => setView("lock")}
            >
              <Heading>{removed ? "Join again" : peer.solo ? "Join a network" : "Join another network"}</Heading>
              {removed ? (
                <p className="text-muted-foreground">
                  This computer gets a new peer ID and brings the pages your fleet fetched.
                </p>
              ) : !peer.solo ? (
                <p className="text-muted-foreground">
                  Your computers leave {network} and bring the pages they fetched.
                </p>
              ) : null}
            </JoinNetwork>
          </SetupColumn>
        </div>
      </OverlayShell>
    );
  }

  if (view === "afresh") {
    return (
      <OverlayShell onBack={() => setView("lock")}>
        <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,12vh,7rem)]">
          <SetupColumn>
            <StartAfresh
              generation={generation}
              network={network}
              close={() => setView("lock")}
              started={() => setView("lock")}
            />
          </SetupColumn>
        </div>
      </OverlayShell>
    );
  }

  if (view === "delete") {
    return (
      <OverlayShell onBack={() => setView("lock")}>
        <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,12vh,7rem)]">
          <SetupColumn>
            <Heading>Delete everything on this computer?</Heading>
            <DeletePeer close={() => setView("lock")} />
          </SetupColumn>
        </div>
      </OverlayShell>
    );
  }

  if (view === "settings") {
    return (
      <OverlayShell onBack={() => setView("lock")}>
        <LockedSettings
          peer={peer}
          browser={browser}
          generation={generation}
          onJoin={() => setView("join")}
          onDelete={() => setView("delete")}
        />
      </OverlayShell>
    );
  }

  const sandboxChecking = lock.reason === "sandboxBlocked" && Boolean(browser?.allowNoSandbox);

  return (
    <div
      data-locked-page={lock.reason}
      className="fixed inset-0 z-[60] pointer-events-auto flex flex-col bg-background text-sm text-foreground"
    >
      <div data-tauri-drag-region className="flex h-10 shrink-0 items-center px-3 mac:pl-24">
        <OwcLogo className="pointer-events-none h-3.5 w-auto" />
      </div>
      <div className="flex min-h-0 flex-1 overflow-y-auto px-6 pb-10">
        <div
          className="m-auto flex max-w-md min-w-0 flex-col items-center gap-5 text-center wrap-anywhere"
          aria-live="polite"
        >
          <Heading>{lock.title}</Heading>
          {lock.detail && <p className="text-muted-foreground">{lock.detail}</p>}
          <p className="text-muted-foreground">{lock.advice}</p>

          {lock.reason === "sandboxBlocked" && (
            <div className="flex flex-col items-center gap-2">
              {sandboxChecking ? (
                <div role="status" className="flex items-center gap-2 text-xs text-muted-foreground">
                  <LoadingTiles />
                  <span>Checking again…</span>
                </div>
              ) : (
                <Button
                  type="button"
                  variant="outline"
                  disabled={sandbox.pending}
                  onClick={() => void sandbox.setAllowed(true)}
                >
                  {sandbox.pending ? "Enabling…" : "Allow running without sandbox"}
                </Button>
              )}
              {sandbox.error && (
                <p role="alert" className="text-xs text-destructive-foreground select-text">
                  {sandbox.error}
                </p>
              )}
            </div>
          )}

          {lock.reason === "browserBroken" && (
            <div className="flex flex-col items-center gap-2">
              <Button
                type="button"
                variant="outline"
                disabled={reinstall.pending}
                onClick={() => void reinstall.reinstall()}
              >
                {reinstall.pending ? "Installing…" : "Install it again"}
              </Button>
              {reinstall.error && (
                <p role="alert" className="text-xs text-destructive-foreground select-text">
                  {reinstall.error}
                </p>
              )}
            </div>
          )}

          {lock.reason === "removedFromNetwork" && (
            <div className="flex flex-wrap items-center justify-center gap-2">
              <Button type="button" variant="outline" onClick={() => setView("join")}>
                Join again
              </Button>
              <Button type="button" variant="ghost" onClick={() => setView("afresh")}>
                Start afresh
              </Button>
            </div>
          )}

          <div className="flex items-center justify-center gap-3 pt-4">
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="text-muted-foreground hover:text-foreground"
              onClick={() => setView("logs")}
            >
              Logs
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="text-muted-foreground hover:text-foreground"
              onClick={() => setView("settings")}
            >
              Settings
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

function OverlayShell({ onBack, children }: { onBack: () => void; children: React.ReactNode }) {
  return (
    <div
      data-locked-page="subview"
      className="fixed inset-0 z-[60] pointer-events-auto flex flex-col bg-background text-sm text-foreground"
    >
      <div
        data-tauri-drag-region
        className="flex h-10 shrink-0 items-center gap-2 border-b bg-sidebar px-3 mac:pl-24"
      >
        <Button type="button" size="xs" variant="ghost" onClick={onBack}>
          <ArrowLeft className="size-3.5" />
          Back
        </Button>
      </div>
      {children}
    </div>
  );
}

function LockedSettings({
  peer,
  browser,
  generation,
  onJoin,
  onDelete,
}: {
  peer: PeerStatus;
  browser: BrowserCheck | null | undefined;
  generation: number;
  onJoin: () => void;
  onDelete: () => void;
}) {
  const run = useContext(RunPeerAction);
  const sandbox = useBrowserSandbox(generation);
  const { data: update, checkNow, applyUpdate, applyError, isApplying } = useAppUpdate();
  const canApply =
    update &&
    update.latestVersion &&
    (update.state === "available" || update.state === "readyToRestart") &&
    update.canSelfUpdate;

  return (
    <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,10vh,5rem)]">
      <SetupColumn>
        <Heading>Settings</Heading>

        <section className="space-y-2 rounded-lg border p-4">
          <h2 className="text-xs font-semibold tracking-tight text-foreground">Network</h2>
          <p className="text-xs text-muted-foreground">
            {peer.solo
              ? "Running in solo mode on this computer."
              : "Move this computer to another network or add contacts from a newer invitation."}
          </p>
          <Button type="button" size="sm" variant="outline" onClick={onJoin}>
            {peer.solo ? "Join a network" : "Join another network…"}
          </Button>
        </section>

        <section className="space-y-2 rounded-lg border p-4">
          <h2 className="text-xs font-semibold tracking-tight text-foreground">Update</h2>
          <p className="text-xs text-muted-foreground">
            {update
              ? `OWC v${update.currentVersion}${
                  update.latestVersion && (update.state === "available" || update.state === "readyToRestart")
                    ? ` · v${update.latestVersion} available`
                    : update.state === "upToDate"
                      ? " · Up to date"
                      : ""
                }`
              : peer.softwareVersion
                ? `OWC v${peer.softwareVersion}`
                : "Check for a newer version of OWC."}
          </p>
          {(applyError || update?.error) && (
            <p role="alert" className="text-xs text-destructive-foreground select-text">
              {applyError ?? update?.error}
            </p>
          )}
          <div className="flex flex-wrap gap-2">
            {canApply ? (
              <Button type="button" size="sm" variant="outline" disabled={isApplying} onClick={applyUpdate}>
                {isApplying
                  ? "Updating…"
                  : update.state === "readyToRestart"
                    ? "Restart to update"
                    : `Update to ${update.latestVersion}`}
              </Button>
            ) : (
              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={update?.state === "checking"}
                onClick={checkNow}
              >
                {update?.state === "checking" ? "Checking…" : "Check for updates"}
              </Button>
            )}
          </div>
        </section>

        {browser?.allowNoSandbox && (
          <section className="space-y-2 rounded-lg border p-4">
            <h2 className="text-xs font-semibold tracking-tight text-foreground">Browser sandbox</h2>
            <p className="text-xs text-muted-foreground">Running without the browser sandbox is enabled.</p>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={sandbox.pending}
              onClick={() => void sandbox.setAllowed(false)}
            >
              {sandbox.pending ? "Updating…" : "Require sandbox"}
            </Button>
            {sandbox.error && (
              <p role="alert" className="text-xs text-destructive-foreground select-text">
                {sandbox.error}
              </p>
            )}
          </section>
        )}

        <section className="space-y-2 rounded-lg border p-4">
          <h2 className="text-xs font-semibold tracking-tight text-foreground">This computer</h2>
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" variant="outline" onClick={() => run("restart")}>
              Restart peer
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              className="text-destructive-foreground"
              onClick={onDelete}
            >
              Delete peer…
            </Button>
          </div>
        </section>
      </SetupColumn>
    </div>
  );
}
