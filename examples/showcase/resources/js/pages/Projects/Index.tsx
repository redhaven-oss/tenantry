import { Head, Link } from '@inertiajs/react';

import { Badge, Card, EmptyState, PageHeader, buttonClass } from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';
import type { Project } from '@/types';

export default function Index({ projects }: { projects: Project[] }) {
    return (
        <AppLayout>
            <Head title="Projects" />
            <PageHeader
                title="Projects"
                actions={
                    <Link href="/projects/create" className={buttonClass}>
                        New project
                    </Link>
                }
            />
            <Card>
                {projects.length === 0 && <EmptyState>No projects yet.</EmptyState>}
                <ul className="divide-y divide-zinc-100">
                    {projects.map((project) => (
                        <li key={project.id} className="flex items-center justify-between gap-4 py-3">
                            <div className="flex flex-col gap-0.5">
                                <div className="flex items-center gap-2">
                                    <Link
                                        href={`/projects/${project.id}`}
                                        className="font-medium text-teal-800 hover:underline"
                                    >
                                        {project.name}
                                    </Link>
                                    {project.public && <Badge tone="teal">public</Badge>}
                                </div>
                                <div className="text-sm text-zinc-500">{project.description}</div>
                            </div>
                            <span className="shrink-0 text-sm text-zinc-600">
                                {project.tasks_count ?? 0} tasks · {project.members_count ?? 0} members
                            </span>
                        </li>
                    ))}
                </ul>
            </Card>
        </AppLayout>
    );
}
