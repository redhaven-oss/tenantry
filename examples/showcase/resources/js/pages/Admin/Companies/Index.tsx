import { Head, Link } from '@inertiajs/react';

import { Badge, Card, EmptyState, PageHeader, buttonClass } from '@/components/ui';
import AdminLayout from '@/layouts/AdminLayout';
import type { Company } from '@/types';

export default function Index({ companies }: { companies: Company[] }) {
    return (
        <AdminLayout>
            <Head title="Companies" />
            <PageHeader
                title="Companies"
                actions={
                    <Link href="/admin/companies/create" className={buttonClass}>
                        New company
                    </Link>
                }
            />
            <Card>
                {companies.length === 0 ? (
                    <EmptyState>No companies yet. Each company you add is a tenant.</EmptyState>
                ) : (
                    <table className="w-full text-left text-sm">
                        <thead className="text-zinc-500">
                            <tr>
                                <th className="pb-2 font-medium">ID</th>
                                <th className="pb-2 font-medium">Name</th>
                                <th className="pb-2 font-medium">Plan</th>
                                <th className="pb-2 font-medium">Domains</th>
                                <th className="pb-2 font-medium">Status</th>
                            </tr>
                        </thead>
                        <tbody className="divide-y divide-zinc-100">
                            {companies.map((company) => (
                                <tr key={company.id}>
                                    <td className="py-3">
                                        <Link
                                            href={`/admin/companies/${company.id}`}
                                            className="font-mono font-medium text-teal-800 hover:underline"
                                        >
                                            {company.id}
                                        </Link>
                                    </td>
                                    <td className="py-3">{company.name}</td>
                                    <td className="py-3">{company.plan && <Badge>{company.plan}</Badge>}</td>
                                    <td className="py-3 font-mono text-xs text-zinc-600">
                                        {company.domains.join(', ')}
                                    </td>
                                    <td className="py-3">
                                        <Badge tone={company.down ? 'red' : 'teal'}>{company.down ? 'down' : 'up'}</Badge>
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                )}
            </Card>
        </AdminLayout>
    );
}
