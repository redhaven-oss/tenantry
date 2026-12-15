import { Head, usePage } from '@inertiajs/react';

import type { Project, SharedProps } from '@/types';

export default function Roadmap({ projects }: { projects: Project[] }) {
    const { name, tenant } = usePage<SharedProps>().props;
    const company = tenant?.name ?? tenant?.id ?? name;

    return (
        <div className="min-h-screen bg-zinc-50 font-sans text-zinc-800">
            <Head title={`${company} roadmap`} />
            <main className="mx-auto flex max-w-2xl flex-col gap-8 px-4 py-16">
                <div className="flex flex-col gap-1">
                    <h1 className="text-3xl font-semibold text-zinc-900">{company}</h1>
                    <p className="text-zinc-500">Public roadmap</p>
                </div>
                {projects.length === 0 && <p className="text-sm text-zinc-500">Nothing on the roadmap yet.</p>}
                {projects.map((project) => {
                    const tasks = project.tasks ?? [];
                    const done = tasks.filter((task) => task.done).length;
                    const percent = tasks.length === 0 ? 0 : Math.round((done / tasks.length) * 100);

                    return (
                        <section
                            key={project.id}
                            className="flex flex-col gap-3 rounded-xl border border-zinc-200 bg-white p-6 shadow-sm"
                        >
                            <h2 className="font-medium text-zinc-900">{project.name}</h2>
                            <p className="text-sm text-zinc-600">{project.description}</p>
                            <div className="h-2 overflow-hidden rounded-full bg-zinc-100">
                                <div className="h-full rounded-full bg-teal-600" style={{ width: `${percent}%` }} />
                            </div>
                            <div className="text-sm text-zinc-500">
                                {done} of {tasks.length} tasks done
                            </div>
                        </section>
                    );
                })}
            </main>
        </div>
    );
}
