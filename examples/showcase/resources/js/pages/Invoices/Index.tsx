import { Head, Link } from '@inertiajs/react';

import { Card, EmptyState, PageHeader, PaidBadge } from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';
import { dollars } from '@/lib/format';
import type { Invoice } from '@/types';

export default function Index({ invoices }: { invoices: Invoice[] }) {
    return (
        <AppLayout>
            <Head title="Invoices" />
            <PageHeader title="Invoices" />
            <Card>
                {invoices.length === 0 ? (
                    <EmptyState>No invoices yet. The central admin issues one each month.</EmptyState>
                ) : (
                    <table className="w-full text-left text-sm">
                        <thead className="text-zinc-500">
                            <tr>
                                <th className="pb-2 font-medium">Number</th>
                                <th className="pb-2 font-medium">Period</th>
                                <th className="pb-2 text-right font-medium">Total</th>
                                <th className="pb-2 text-right font-medium">Status</th>
                            </tr>
                        </thead>
                        <tbody className="divide-y divide-zinc-100">
                            {invoices.map((invoice) => (
                                <tr key={invoice.id}>
                                    <td className="py-3">
                                        <Link
                                            href={`/invoices/${invoice.id}`}
                                            className="font-medium text-teal-800 hover:underline"
                                        >
                                            {invoice.number}
                                        </Link>
                                        <div className="font-mono text-xs text-zinc-400">{invoice.id}</div>
                                    </td>
                                    <td className="py-3">{invoice.period}</td>
                                    <td className="py-3 text-right">{dollars(invoice.total_cents)}</td>
                                    <td className="py-3 text-right">
                                        <PaidBadge paid={invoice.paid} />
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                )}
            </Card>
        </AppLayout>
    );
}
