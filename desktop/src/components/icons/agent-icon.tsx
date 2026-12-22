import type { ComponentProps } from "react";

export function AgentIcon(props: ComponentProps<"svg">) {
  return (
    <svg
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.4}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...props}
    >
      <path d="M8 1.5 14.5 8 8 14.5 1.5 8Z" />
      <rect x="6.4" y="6.4" width="3.2" height="3.2" rx="0.65" fill="currentColor" stroke="none" />
    </svg>
  );
}
