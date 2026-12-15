import { Link, usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import type { SharedProps } from '@/types';

interface Props {
    brand: string;
    home: string;
    links: { href: string; label: string }[];
    children: ReactNode;
}

export default function Shell({ brand, home, links, children }: Props) {
    const { props, url, flash } = usePage<SharedProps>();
    const user = props.auth.user;

    return (
        <div className="min-h-screen bg-zinc-50 font-sans text-zinc-800">
            <header className="border-b border-zinc-200 bg-white">
                <div className="mx-auto flex max-w-6xl flex-wrap items-center gap-6 px-4 py-3">
                    <Link href={home} className="font-semibold text-teal-800">
                        {brand}
                    </Link>
                    <nav className="flex flex-1 flex-wrap gap-1">
                        {links.map((link) => (
                            <Link
                                key={link.href}
                                href={link.href}
                                className={`rounded-md px-3 py-1.5 text-sm ${
                                    url.startsWith(link.href)
                                        ? 'bg-teal-50 font-medium text-teal-800'
                                        : 'text-zinc-600 hover:bg-zinc-100'
                                }`}
                            >
                                {link.label}
                            </Link>
                        ))}
                    </nav>
                    {user && (
                        <div className="flex items-center gap-3 text-sm">
                            <span className="text-zinc-600">{user.name}</span>
                            <Link
                                href="/logout"
                                method="delete"
                                as="button"
                                className="rounded-md px-3 py-1.5 text-zinc-600 hover:bg-zinc-100"
                            >
                                Log out
                            </Link>
                        </div>
                    )}
                </div>
            </header>
            <main className="mx-auto flex max-w-6xl flex-col gap-6 px-4 py-8">
                {typeof flash.toast === 'string' && (
                    <div className="rounded-lg border border-teal-200 bg-teal-50 px-4 py-3 text-sm text-teal-900">
                        {flash.toast}
                    </div>
                )}
                {children}
            </main>
        </div>
    );
}
