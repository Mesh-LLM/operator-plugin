import Link from "next/link";

export default function NotFound() {
  return (
    <main className="operator-not-found">
      <p className="operator-not-found__eyebrow">404</p>
      <h1>Page not found</h1>
      <p>The documentation may have moved, or the address may be incomplete.</p>
      <Link href="/">Return to Operator docs</Link>
    </main>
  );
}
