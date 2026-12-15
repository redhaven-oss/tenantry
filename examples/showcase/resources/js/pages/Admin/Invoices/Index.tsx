import { Form, Head, Link } from '@inertiajs/react';

import { Card, EmptyState, PageHeader, PaidBadge, secondaryButtonClass } from '@/components/ui';
import AdminLayout from '@/layouts/AdminLayout';
import { dollars } from '@/lib/format';
import type { Invoice } from '@/types';

export default function Index({ invoices }: { invoices: Invoice[] }) {
    return (
        <AdminLayout>
            <Head title="Invoices" />
            <PageHeader title="Invoices" />
            <p className="text-sm text-zinc-600">
                The invoices of every tenant, from the central database. Each key starts with its tenant.
            </p>
            <Card>
                {invoices.length === 0 ? (
                    <EmptyState>No invoices yet. Issue one from a company's page.</EmptyState>
                ) : (
                    <table className="w-full text-left text-sm">
                        <thead className="text-zinc-500">
                            <tr>
                                <th className="pb-2 font-medium">Tenant</th>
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
                                            href={`/admin/companies/${invoice.tenant_id}`}
                                            className="font-mono text-teal-800 hover:underline"
                                        >
                                            {invoice.tenant_id}
                                        </Link>
                                    </td>
                                    <td className="py-3">
                                        {invoice.number}
                                        <div className="font-mono text-xs text-zinc-400">{invoice.id}</div>
                                    </td>
                                    <td className="py-3">{invoice.period}</td>
                                    <td className="py-3 text-right">{dollars(invoice.total_cents)}</td>
                                    <td className="py-3">
                                        <div className="flex items-center justify-end gap-3">
                                            {!invoice.paid && (
                                                <Form
                                                    action={`/admin/invoices/${invoice.id}`}
                                                    method="put"
                                                    options={{ preserveScroll: true }}
                                                >
                                                    {({ processing }) => (
                                                        <button
                                                            type="submit"
                                                            disabled={processing}
                                                            className={secondaryButtonClass}
                                                        >
                                                            Mark paid
                                                        </button>
                                                    )}
                                                </Form>
                                            )}
                                            <PaidBadge paid={invoice.paid} />
                                        </div>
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
