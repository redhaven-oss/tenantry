import { Form, Head, Link } from '@inertiajs/react';

import {
    Badge,
    Card,
    EmptyState,
    Field,
    PageHeader,
    PaidBadge,
    SectionTitle,
    UsageList,
    buttonClass,
    dangerButtonClass,
    inputClass,
    secondaryButtonClass,
} from '@/components/ui';
import AdminLayout from '@/layouts/AdminLayout';
import { dollars } from '@/lib/format';
import type { Company, Invoice, Usage, User } from '@/types';

interface Props {
    company: Company;
    users: User[];
    invoices: Invoice[];
    usage: Usage[];
    period: string;
}

export default function Show({ company, users, invoices, usage, period }: Props) {
    const title = company.name ?? company.id;

    return (
        <AdminLayout>
            <Head title={title} />
            <PageHeader
                title={title}
                actions={<Badge tone={company.down ? 'red' : 'teal'}>{company.down ? 'down' : 'up'}</Badge>}
            />
            <div className="grid gap-6 md:grid-cols-2">
                <Details company={company} />
                <Maintenance company={company} />
                <Card>
                    <SectionTitle>Users</SectionTitle>
                    <p className="mb-3 text-sm text-zinc-600">
                        These live in the tenant's database. Logging in as one opens the tenant's host.
                    </p>
                    {users.length === 0 && <EmptyState>No users.</EmptyState>}
                    <ul className="divide-y divide-zinc-100">
                        {users.map((user) => (
                            <li key={user.id} className="flex items-center justify-between gap-4 py-2 text-sm">
                                <div>
                                    <div className="text-zinc-900">{user.name}</div>
                                    <div className="text-zinc-500">{user.email}</div>
                                </div>
                                <Form action={`/admin/companies/${company.id}/impersonations`} method="post">
                                    {({ processing }) => (
                                        <>
                                            <input type="hidden" name="user_id" value={user.id} />
                                            <button type="submit" disabled={processing} className={secondaryButtonClass}>
                                                Log in as {user.name}
                                            </button>
                                        </>
                                    )}
                                </Form>
                            </li>
                        ))}
                    </ul>
                </Card>
                <Card>
                    <SectionTitle>Usage in {period}</SectionTitle>
                    <UsageList usage={usage} />
                </Card>
                <Invoices company={company} invoices={invoices} />
                <Card className="border-red-200">
                    <SectionTitle>Danger zone</SectionTitle>
                    <p className="mb-4 text-sm text-zinc-600">
                        This drops the tenant's database, deletes its rows of the tenant tables and its files, and
                        then the tenant itself.
                    </p>
                    <Form
                        action={`/admin/companies/${company.id}`}
                        method="delete"
                        onBefore={() => confirm(`Delete ${title} and its database?`)}
                    >
                        {({ processing }) => (
                            <button type="submit" disabled={processing} className={dangerButtonClass}>
                                Delete the company and its database
                            </button>
                        )}
                    </Form>
                </Card>
            </div>
        </AdminLayout>
    );
}

function Details({ company }: { company: Company }) {
    return (
        <Card className="flex flex-col gap-4">
            <SectionTitle>Details</SectionTitle>
            <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 text-sm">
                <dt className="text-zinc-500">ID</dt>
                <dd className="font-mono text-zinc-900">{company.id}</dd>
                <dt className="text-zinc-500">Host</dt>
                <dd>
                    {company.url ? (
                        <a href={company.url} className="text-teal-800 hover:underline">
                            {new URL(company.url).host}
                        </a>
                    ) : (
                        'none'
                    )}
                </dd>
            </dl>
            <Form
                action={`/admin/companies/${company.id}`}
                method="put"
                options={{ preserveScroll: true }}
                className="flex items-end gap-2"
            >
                {({ errors, processing }) => (
                    <>
                        <Field label="Plan" error={errors.plan}>
                            <select name="plan" defaultValue={company.plan ?? 'free'} className={inputClass}>
                                <option value="free">free</option>
                                <option value="pro">pro</option>
                            </select>
                        </Field>
                        <button type="submit" disabled={processing} className={secondaryButtonClass}>
                            Change the plan
                        </button>
                    </>
                )}
            </Form>
            <Domains company={company} />
        </Card>
    );
}

function Domains({ company }: { company: Company }) {
    return (
        <div className="flex flex-col gap-2">
            <span className="text-sm font-medium text-zinc-700">Domains</span>
            <ul className="flex flex-col gap-1 text-sm">
                {company.domains.map((domain) => (
                    <li key={domain} className="flex items-center justify-between gap-2">
                        <span className="font-mono text-zinc-800">{domain}</span>
                        {company.domains.length > 1 && (
                            <Form
                                action={`/admin/companies/${company.id}/domains/${domain}`}
                                method="delete"
                                options={{ preserveScroll: true }}
                            >
                                {({ processing }) => (
                                    <button type="submit" disabled={processing} className="text-red-700 hover:underline">
                                        Remove
                                    </button>
                                )}
                            </Form>
                        )}
                    </li>
                ))}
            </ul>
            <Form
                action={`/admin/companies/${company.id}/domains`}
                method="post"
                resetOnSuccess
                options={{ preserveScroll: true }}
                className="flex items-end gap-2"
            >
                {({ errors, processing }) => (
                    <>
                        <Field label="Add a domain" error={errors.domain} className="flex-1">
                            <input name="domain" placeholder="projects.acme.localhost" className={inputClass} />
                        </Field>
                        <button type="submit" disabled={processing} className={secondaryButtonClass}>
                            Add
                        </button>
                    </>
                )}
            </Form>
        </div>
    );
}

function Maintenance({ company }: { company: Company }) {
    return (
        <Card className="flex flex-col gap-3">
            <SectionTitle>Maintenance</SectionTitle>
            <p className="text-sm text-zinc-600">
                While the tenant is down, each request to its host gets a 503. The central admin still works on it.
            </p>
            <Form
                action={`/admin/companies/${company.id}/maintenance`}
                method={company.down ? 'delete' : 'post'}
                options={{ preserveScroll: true }}
            >
                {({ processing }) => (
                    <button type="submit" disabled={processing} className={company.down ? buttonClass : dangerButtonClass}>
                        {company.down ? 'Bring back up' : 'Take down for maintenance'}
                    </button>
                )}
            </Form>
            <p className="text-sm text-zinc-600">
                After a deploy with a new tenant migration, migrate the tenant here, or every tenant with{' '}
                <code>laravel tenants:migrate</code>.
            </p>
            <Form action={`/admin/companies/${company.id}/migrations`} method="post" options={{ preserveScroll: true }}>
                {({ processing }) => (
                    <button type="submit" disabled={processing} className={buttonClass}>
                        Run its pending migrations
                    </button>
                )}
            </Form>
        </Card>
    );
}

function Invoices({ company, invoices }: { company: Company; invoices: Invoice[] }) {
    return (
        <Card className="flex flex-col gap-3">
            <SectionTitle>Invoices</SectionTitle>
            {invoices.length === 0 && <EmptyState>No invoices yet.</EmptyState>}
            <ul className="divide-y divide-zinc-100 text-sm">
                {invoices.map((invoice) => (
                    <li key={invoice.id} className="flex items-center justify-between gap-4 py-2">
                        <div>
                            <div className="text-zinc-900">
                                {invoice.number} · {invoice.period}
                            </div>
                            <div className="font-mono text-xs text-zinc-400">{invoice.id}</div>
                        </div>
                        <div className="flex items-center gap-3">
                            <span>{dollars(invoice.total_cents)}</span>
                            <PaidBadge paid={invoice.paid} />
                        </div>
                    </li>
                ))}
            </ul>
            <div className="flex items-center justify-between gap-4">
                <Form action={`/admin/companies/${company.id}/invoices`} method="post" options={{ preserveScroll: true }}>
                    {({ processing }) => (
                        <button type="submit" disabled={processing} className={buttonClass}>
                            Issue this month's invoice
                        </button>
                    )}
                </Form>
                <Link href="/admin/invoices" className="text-sm text-teal-800 hover:underline">
                    Every tenant's invoices
                </Link>
            </div>
        </Card>
    );
}
