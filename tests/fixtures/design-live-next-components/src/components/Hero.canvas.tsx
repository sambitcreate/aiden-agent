import * as React from "react";
import Link from "next/link";
import Image from "next/image";
import { usePathname, useRouter } from "next/navigation";
import { Inter } from "next/font/google";
import Script from "next/script";
import { HERO_COPY } from "@/lib/copy";

const inter = Inter({ subsets: ["latin"], variable: "--font-inter" });

export const meta = {
  title: "Hero",
  width: 420,
  height: 260,
};

export function HeroBanner() {
  const router = useRouter();
  const pathname = usePathname();
  const [clicks, setClicks] = React.useState(0);
  const envVal = process.env.NEXT_PUBLIC_FOO ?? "unset";

  return (
    <section
      data-testid="next-hero"
      className={inter.className}
      style={{ ...inter.style, display: "flex", flexDirection: "column", gap: 8 }}
    >
      <Script src="https://external.example/blocked.js" />
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <Image data-testid="img-string" src="/logo.png" alt="Logo string" width={24} height={24} />
        <Image
          data-testid="img-object"
          src={{ src: "/logo.png", width: 24, height: 24 }}
          alt="Logo object"
        />
        <span data-testid="alias-copy">{HERO_COPY}</span>
      </div>
      <div data-testid="nav-path">{pathname}</div>
      <div data-testid="env-value">{envVal}</div>
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <Link
          data-testid="next-link"
          href="/pricing"
          onClick={() => {
            router.prefetch("/pricing");
            setClicks((n) => n + 1);
          }}
        >
          Open pricing
        </Link>
        <span data-testid="link-clicks">{String(clicks)}</span>
      </div>
    </section>
  );
}
