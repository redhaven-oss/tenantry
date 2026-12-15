import { Form, Head, Link, usePage } from '@inertiajs/react';

import { Card, EmptyState, PageHeader, SectionTitle, UsageList, buttonClass } from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';
import type { SharedProps, Task, Usage } from '@/types';

interface Props {
    stats: { projects: number; openTasks: number; members: number };
    myTasks: Task[];
    views: number;
    usage: Usage[];
}

export default function Dashboard({ stats, myTasks, views, usage }: Props) {
    const tiles = [
        { label: 'Projects', value: stats.projects },
        { label: 'Open tasks', value: stats.openTasks },
        { label: 'Members', value: stats.members },
    ];

    return (
        <AppLayout>
            <Head title="Dashboard" />
            <PageHeader title="Dashboard" />
            <div className="grid grid-cols-3 gap-4">
                {tiles.map((tile) => (
                    <Card key={tile.label}>
                        <div className="text-sm text-zinc-500">{tile.label}</div>
                        <div className="text-3xl font-semibold text-zinc-900">{tile.value}</div>
                    </Card>
                ))}
            </div>
            <div className="grid gap-6 md:grid-cols-3">
                <Card className="md:col-span-2">
                    <SectionTitle>Your open tasks</SectionTitle>
                    {myTasks.length === 0 && <EmptyState>Nothing is assigned to you.</EmptyState>}
                    <ul className="divide-y divide-zinc-100">
                        {myTasks.map((task) => (
                            <li key={task.id} className="flex items-center justify-between gap-4 py-3">
                                <Link href={`/projects/${task.project_id}`} className="text-teal-800 hover:underline">
                                    {task.title}
                                </Link>
                                <span className="text-sm text-zinc-500">{task.project?.name}</span>
                            </li>
                        ))}
                    </ul>
                </Card>
                <Card>
                    <SectionTitle>Usage this month</SectionTitle>
                    <UsageList usage={usage} />
                </Card>
            </div>
            <ApiToken />
            <p className="text-sm text-zinc-500">
                You viewed this dashboard {views} {views === 1 ? 'time' : 'times'} today. The count lives in the
                cache under a key of this tenant, so no other tenant can read it.
            </p>
        </AppLayout>
    );
}

function ApiToken() {
    const { props, flash } = usePage<SharedProps & { api: string }>();
    const token = typeof flash.apiToken === 'string' ? flash.apiToken : null;
    const curl = `curl -H "Authorization: Bearer ${token}" ${props.api}`;

    return (
        <Card className="flex flex-col gap-3">
            <SectionTitle>API token</SectionTitle>
            <p className="text-sm text-zinc-600">
                A token works only on this tenant. It starts with the tenant's ID, so the API on the central host
                finds the tenant from the token.
            </p>
            {token && (
                <div className="flex flex-col gap-2 rounded-lg border border-amber-200 bg-amber-50 p-4 text-sm">
                    <span className="text-amber-900">Copy it now. It is shown only once.</span>
                    <code className="font-mono break-all text-zinc-900">{token}</code>
                    <code className="font-mono break-all text-zinc-600">{curl}</code>
                </div>
            )}
            <Form action="/api-token" method="post">
                {({ processing }) => (
                    <button type="submit" disabled={processing} className={buttonClass}>
                        Make a new API token
                    </button>
                )}
            </Form>
        </Card>
    );
}
