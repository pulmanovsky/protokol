import * as React from "react"
import { Slot } from "@radix-ui/react-slot"
import { cva, type VariantProps } from "class-variance-authority"

import { cn } from "@/lib/utils"

const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-full text-[13px] font-normal transition-colors disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg]:size-4 [&_svg]:shrink-0",
  {
    variants: {
      variant: {
        default:
          "accent-button",
        destructive:
          "accent-button [--blue:#ff3b30]",
        outline:
          "secondary-button",
        secondary:
          "secondary-button",
        ghost: "text-gray-900 hover:bg-[var(--selected)]",
        link: "text-[color:var(--blue)] underline-offset-4 hover:underline",
        green: "accent-button",
        blue: "accent-button",
        red: "accent-button [--blue:#ff3b30]",
        gray: "secondary-button",
      },
      size: {
        default: "h-7 px-[15px]",
        sm: "h-6 rounded-[6px] px-3",
        lg: "h-9 px-[19px]",
        icon: "h-7 w-7",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  asChild?: boolean
}

const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, asChild = false, ...props }, ref) => {
    const Comp = asChild ? Slot : "button"
    return (
      <Comp
        className={cn(buttonVariants({ variant, size, className }))}
        ref={ref}
        {...props}
      />
    )
  }
)
Button.displayName = "Button"

export { Button, buttonVariants }
