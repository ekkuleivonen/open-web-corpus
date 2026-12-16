import * as React from "react"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"
import { RefreshCw } from "lucide-react"
import { Slot } from "radix-ui"

const buttonVariants = cva(
  "relative inline-flex shrink-0 cursor-default items-center justify-center gap-2 rounded-[var(--control-radius)] border text-[13px] font-medium whitespace-nowrap outline-none transition-[box-shadow,scale] before:pointer-events-none before:absolute before:inset-0 before:rounded-[calc(var(--control-radius)-1px)] active:scale-[0.97] focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset focus-visible:ring-offset-1 focus-visible:ring-offset-background disabled:pointer-events-none disabled:opacity-40 [&_svg]:pointer-events-none [&_svg]:-mx-0.5 [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    variants: {
      variant: {
        default:
          "border-primary bg-primary text-primary-foreground shadow-xs shadow-primary/24 not-disabled:inset-shadow-[0_1px_--theme(--color-white/16%)] hover:bg-primary/90 active:shadow-none active:inset-shadow-[0_1px_--theme(--color-black/8%)] disabled:border-border disabled:bg-foreground/6 disabled:text-muted-foreground disabled:opacity-100 disabled:shadow-none",
        destructive:
          "border-destructive bg-destructive text-white shadow-xs shadow-destructive/24 not-disabled:inset-shadow-[0_1px_--theme(--color-white/16%)] hover:bg-destructive/90 active:shadow-none",
        "destructive-outline":
          "border-destructive/35 bg-transparent text-destructive-foreground hover:border-destructive/60 hover:bg-destructive/12",
        outline:
          "border-input bg-popover text-foreground shadow-xs/5 not-dark:bg-clip-padding not-disabled:not-active:before:shadow-[0_1px_--theme(--color-black/4%)] hover:bg-accent active:shadow-none",
        secondary:
          "border-transparent bg-secondary text-secondary-foreground hover:bg-secondary/90 active:bg-secondary/80",
        segment: "border-transparent text-muted-foreground hover:text-foreground aria-pressed:bg-panel dark:aria-pressed:bg-selected aria-pressed:text-foreground aria-pressed:shadow-xs",
        ghost: "border-transparent text-foreground hover:bg-accent",
        link: "border-transparent text-primary underline decoration-muted-foreground/60 underline-offset-4 hover:decoration-current",
      },
      size: {
        default: "h-8 px-[calc(--spacing(3)-1px)]",
        xs: "h-6 gap-1.5 px-[calc(--spacing(2)-1px)] text-xs [&_svg:not([class*='size-'])]:size-3.5",
        sm: "h-7 gap-1.5 px-[calc(--spacing(2.5)-1px)]",
        lg: "h-9 px-[calc(--spacing(3.5)-1px)]",
        icon: "size-8",
        "icon-xs": "size-6 [&_svg:not([class*='size-'])]:size-3.5",
        "icon-sm": "size-7",
        "icon-lg": "size-9",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

function Button({
  className,
  variant = "default",
  size = "default",
  asChild = false,
  ...props
}: React.ComponentProps<"button"> &
  VariantProps<typeof buttonVariants> & {
    asChild?: boolean
  }) {
  const Comp = asChild ? Slot.Root : "button"

  return (
    <Comp
      data-slot="button"
      data-variant={variant}
      data-size={size}
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    />
  )
}

function RefreshButton({ busy, onClick, children = "Refresh" }: {
  busy: boolean; onClick: () => void; children?: React.ReactNode
}) {
  return <Button size="sm" variant="outline" disabled={busy} onClick={onClick}><RefreshCw />{children}</Button>
}

export { Button, buttonVariants, RefreshButton }
