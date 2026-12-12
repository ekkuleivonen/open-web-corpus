import { Outlet } from "@tanstack/react-router";
import { MenuCommands } from "./menu-commands";
import { NetworkScope } from "./network-scope";
import { Sidebar } from "./sidebar";
import { StatusBar } from "./status-bar";

export function Shell() {
  return (
    <div className="flex h-screen overflow-hidden text-foreground">
      <Sidebar />
      <main className="flex min-w-0 flex-1 flex-col bg-background">
        <Outlet />
        <StatusBar />
      </main>
      <MenuCommands />
      <NetworkScope />
    </div>
  );
}
