import { Head, Link, usePage } from '@inertiajs/react';

import { Badge } from '@/components/ui';
import type { SharedProps } from '@/types';

interface Company {
    id: string;
    name: string | null;
    domains: string[];
    down: boolean;
    url: string | null;
    roadmap: string;
}

export default function Home({ companies }: { companies: Company[] }) {
    const { name } = usePage<SharedProps>().props;

    return (
        <div className="min-h-screen bg-zinc-50 font-sans text-zinc-800">
            <Head title={name} />
            <main className="mx-auto flex max-w-3xl flex-col gap-8 px-4 py-16">
                <div className="flex flex-col gap-2">
                    <div className="flex items-center justify-between gap-4">
                        <h1 className="text-3xl font-semibold text-zinc-900">{name}</h1>
                        <Link href="/admin/companies" className="text-sm font-medium text-teal-700 hover:underline">
                            Central admin
                        </Link>
                    </div>
                    <p className="text-zinc-600">
                        One project tracker for many companies. Each company is a tenant with its own host and its own
                        database. Its users log in on its host. This central host serves this page, the public
                        roadmaps, and the central admin.
                    </p>
                </div>
                <section className="flex flex-col gap-3">
                    <h2 className="text-sm font-medium tracking-wide text-zinc-500 uppercase">Companies</h2>
                    {companies.length === 0 && (
                        <p className="text-sm text-zinc-500">
                            No companies yet. Run <code>laravel demo:install</code>.
                        </p>
                    )}
                    {companies.map((company) => (
                        <div
                            key={company.id}
                            className="flex flex-col gap-2 rounded-xl border border-zinc-200 bg-white p-5 shadow-sm"
                        >
                            <div className="flex items-center gap-3">
                                <span className="font-medium text-zinc-900">{company.name ?? company.id}</span>
                                {company.down && <Badge tone="red">down for maintenance</Badge>}
                            </div>
                            <div className="flex flex-wrap gap-4 text-sm">
                                {company.url && (
                                    <a href={company.url} className="text-teal-700 hover:underline">
                                        {new URL(company.url).host}
                                    </a>
                                )}
                                <a href={company.roadmap} className="text-teal-700 hover:underline">
                                    Public roadmap
                                </a>
                            </div>
                        </div>
                    ))}
                </section>
            </main>
        </div>
    );
}
