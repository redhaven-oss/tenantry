import { Head } from '@inertiajs/react';

import { Card, PageHeader, PaidBadge } from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';
import { dollars } from '@/lib/format';
import type { Invoice, InvoiceLine } from '@/types';

export default function Show({ invoice, lines }: { invoice: Invoice; lines: InvoiceLine[] }) {
    return (
        <AppLayout>
            <Head title={`Invoice ${invoice.number}`} />
            <PageHeader title={`Invoice ${invoice.number}`} actions={<PaidBadge paid={invoice.paid} />} />
            <Card className="flex flex-col gap-6">
                <dl className="grid gap-4 text-sm sm:grid-cols-2">
                    <div>
                        <dt className="text-zinc-500">Period</dt>
                        <dd className="text-zinc-900">{invoice.period}</dd>
                    </div>
                    <div>
                        <dt className="text-zinc-500">Key</dt>
                        <dd className="font-mono text-zinc-900">{invoice.id}</dd>
                    </div>
                </dl>
                <p className="text-sm text-zinc-500">
                    The invoices of every tenant live in the central database. Each key starts with its tenant, so a
                    tenant can open only its own.
                </p>
                <table className="w-full text-left text-sm">
                    <thead className="text-zinc-500">
                        <tr>
                            <th className="pb-2 font-medium">Description</th>
                            <th className="pb-2 text-right font-medium">Quantity</th>
                            <th className="pb-2 text-right font-medium">Amount</th>
                        </tr>
                    </thead>
                    <tbody className="divide-y divide-zinc-100">
                        {lines.map((line) => (
                            <tr key={line.id}>
                                <td className="py-3">{line.description}</td>
                                <td className="py-3 text-right">{line.quantity}</td>
                                <td className="py-3 text-right">{dollars(line.amount_cents)}</td>
                            </tr>
                        ))}
                    </tbody>
                    <tfoot>
                        <tr className="border-t border-zinc-200 font-medium text-zinc-900">
                            <td className="pt-3" colSpan={2}>
                                Total
                            </td>
                            <td className="pt-3 text-right">{dollars(invoice.total_cents)}</td>
                        </tr>
                    </tfoot>
                </table>
            </Card>
        </AppLayout>
    );
}
