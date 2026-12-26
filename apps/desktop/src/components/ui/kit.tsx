/**
 * Interactive versions of the product video's UI atoms (MockButton, MockSwitch, MockToast…), so the
 * app looks exactly like the walkthrough.
 */
import { useEffect, type ButtonHTMLAttributes, type ReactNode } from "react";
import { Loader2, X } from "lucide-react";
import { cn } from "@/lib/cn";

type ButtonVariant = "primary" | "secondary" | "blue" | "danger" | "ghost" | "text";

export function Button({
  variant = "secondary",
  size = "md",
  busy,
  className,
  children,
  disabled,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: ButtonVariant; size?: "sm" | "md" | "lg"; busy?: boolean }) {
  const variants: Record<ButtonVariant, string> = {
    primary: "bg-ink text-white hover:bg-ink/85",
    secondary: "border border-line-strong bg-panel text-ink hover:bg-hover",
    blue: "bg-data text-white hover:bg-data-deep",
    danger: "border border-deny/30 bg-panel text-deny hover:bg-deny/5",
    ghost: "text-ink-2 hover:bg-fill-strong hover:text-ink",
    text: "text-data hover:bg-data/10",
  };
  const sizes = { sm: "h-8 px-3 text-[13px]", md: "h-10 px-4 text-[14px]", lg: "h-12 px-5 text-[15px]" };
  return (
    <button
      type="button"
      disabled={disabled || busy}
      className={cn(
        "inline-flex shrink-0 items-center justify-center gap-2 rounded-lg font-medium whitespace-nowrap transition-colors active:scale-[0.98] disabled:pointer-events-none disabled:opacity-50 [&_svg]:size-4",
        variants[variant],
        sizes[size],
        className,
      )}
      {...rest}
    >
      {busy && <Loader2 className="animate-spin" aria-hidden />}
      {children}
    </button>
  );
}

export function Switch({ on, onChange, label, disabled }: { on: boolean; onChange: (on: boolean) => void; label: string; disabled?: boolean }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!on)}
      className={cn(
        "relative inline-flex h-6 w-10 shrink-0 rounded-full p-[3px] transition-colors duration-200 disabled:opacity-50",
        on ? "bg-allow" : "bg-ink/15",
      )}
    >
      <span
        className="block size-[18px] rounded-full bg-white shadow-[0_1px_3px_rgb(0_0_0/0.3)] transition-transform duration-200"
        style={{ transform: `translateX(${on ? 16 : 0}px)` }}
      />
    </button>
  );
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: { value: T; label: ReactNode }[];
  onChange: (value: T) => void;
}) {
  return (
    <div className="inline-flex rounded-lg bg-fill-strong p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          onClick={() => onChange(o.value)}
          className={cn(
            "inline-flex h-8 items-center gap-1.5 rounded-md px-3 text-[13px] font-medium transition-colors",
            value === o.value ? "bg-panel text-ink shadow-[0_1px_2px_rgb(15_23_42/0.1)]" : "text-ink-2 hover:text-ink",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

export function Dialog({
  open,
  onClose,
  title,
  children,
  footer,
  width = 520,
}: {
  open: boolean;
  onClose: () => void;
  title: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  width?: number;
}) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);
  if (!open) return null;
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-6">
      <div className="absolute inset-0 bg-ink/20" onClick={onClose} />
      <div role="dialog" aria-modal className="relative max-h-full overflow-auto rounded-2xl bg-panel shadow-pop" style={{ width }}>
        <div className="flex items-center justify-between gap-4 px-6 pt-5 pb-1">
          <h2 className="text-[18px] font-semibold tracking-[-0.01em]">{title}</h2>
          <button type="button" onClick={onClose} aria-label="Close" className="rounded-md p-1 text-ink-3 hover:bg-fill-strong hover:text-ink">
            <X className="size-4" />
          </button>
        </div>
        <div className="px-6 py-4">{children}</div>
        {footer && <div className="flex justify-end gap-2 border-t border-line px-6 py-4">{footer}</div>}
      </div>
    </div>
  );
}

export function Toast({ children }: { children: ReactNode }) {
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-6 z-40 flex justify-center">
      <div className="flex max-w-[640px] items-center gap-2.5 rounded-xl bg-ink px-4 py-2.5 text-[14px] font-medium text-white shadow-pop">
        {children}
      </div>
    </div>
  );
}

export function Spinner({ className }: { className?: string }) {
  return <Loader2 className={cn("size-4 animate-spin text-ink-3", className)} aria-label="Loading" />;
}

export function Empty({ icon, title, children, action }: { icon?: ReactNode; title: string; children?: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-8 text-center">
      {icon && <div className="text-ink-3 [&_svg]:size-8">{icon}</div>}
      <p className="text-[17px] font-semibold text-ink">{title}</p>
      {children && <div className="max-w-[440px] text-[14.5px] text-ink-2">{children}</div>}
      {action && <div className="mt-2">{action}</div>}
    </div>
  );
}

export function Field({ label, children, hint }: { label: string; children: ReactNode; hint?: ReactNode }) {
  return (
    <label className="block">
      <span className="mb-1.5 block text-[13px] font-medium text-ink-2">{label}</span>
      {children}
      {hint && <span className="mt-1.5 block text-[12.5px] text-ink-3">{hint}</span>}
    </label>
  );
}

export function TextInput(props: React.InputHTMLAttributes<HTMLInputElement>) {
  return (
    <input
      {...props}
      className={cn(
        "h-10 w-full rounded-lg border border-line-strong bg-panel px-3 text-[14.5px] text-ink outline-none placeholder:text-ink-3 focus:border-data/60 focus:shadow-[0_0_0_4px_rgb(37_99_235/0.12)]",
        props.className,
      )}
    />
  );
}
