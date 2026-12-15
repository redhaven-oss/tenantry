import { Form, Head } from '@inertiajs/react';

import TaskList from '@/components/TaskList';
import {
    Badge,
    Card,
    EmptyState,
    Field,
    PageHeader,
    SectionTitle,
    buttonClass,
    inputClass,
    secondaryButtonClass,
} from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';
import { bytes, day } from '@/lib/format';
import type { Attachment, Comment, Project, Task, User } from '@/types';

interface Props {
    project: Project;
    tasks: Task[];
    members: User[];
    comments: Comment[];
    attachments: Attachment[];
    users: User[];
    channel: string;
}

export default function Show({ project, tasks, members, comments, attachments, users, channel }: Props) {
    return (
        <AppLayout>
            <Head title={project.name} />
            <PageHeader
                title={project.name}
                actions={
                    <Form action={`/projects/${project.id}`} method="put" options={{ preserveScroll: true }}>
                        {({ processing }) => (
                            <>
                                <input type="hidden" name="public" value={project.public ? 'false' : 'true'} />
                                <button type="submit" disabled={processing} className={secondaryButtonClass}>
                                    {project.public ? 'Take off the public roadmap' : 'Put on the public roadmap'}
                                </button>
                            </>
                        )}
                    </Form>
                }
            />
            <div className="flex items-center gap-3 text-zinc-600">
                {project.public && <Badge tone="teal">public</Badge>}
                <p className="whitespace-pre-line">{project.description}</p>
            </div>
            <div className="grid gap-6 md:grid-cols-3">
                <div className="flex flex-col gap-6 md:col-span-2">
                    <TaskList project={project} tasks={tasks} users={users} />
                    <Comments project={project} comments={comments} />
                </div>
                <div className="flex flex-col gap-6">
                    <Members project={project} members={members} users={users} />
                    <Files project={project} attachments={attachments} />
                    <Jobs project={project} />
                    <p className="text-sm text-zinc-500">
                        Live updates of this project broadcast on the private channel{' '}
                        <code className="font-mono text-zinc-700">{channel}</code>.
                    </p>
                </div>
            </div>
        </AppLayout>
    );
}

function Comments({ project, comments }: { project: Project; comments: Comment[] }) {
    return (
        <Card className="flex flex-col gap-4">
            <SectionTitle>Comments</SectionTitle>
            {comments.length === 0 && <EmptyState>No comments yet.</EmptyState>}
            <ul className="flex flex-col gap-3">
                {comments.map((comment) => (
                    <li key={comment.id} className="text-sm">
                        <div className="text-zinc-500">
                            <span className="font-medium text-zinc-800">{comment.user?.name}</span> ·{' '}
                            {day(comment.created_at)}
                        </div>
                        <p className="whitespace-pre-line text-zinc-700">{comment.body}</p>
                    </li>
                ))}
            </ul>
            <Form
                action={`/projects/${project.id}/comments`}
                method="post"
                resetOnSuccess
                options={{ preserveScroll: true }}
                className="flex flex-col gap-3"
            >
                {({ errors, processing }) => (
                    <>
                        <Field label="Add a comment" error={errors.body}>
                            <textarea name="body" rows={3} className={inputClass} />
                        </Field>
                        <button type="submit" disabled={processing} className={`${buttonClass} self-start`}>
                            Comment
                        </button>
                    </>
                )}
            </Form>
        </Card>
    );
}

function Members({ project, members, users }: { project: Project; members: User[]; users: User[] }) {
    const others = users.filter((user) => !members.some((member) => member.id === user.id));

    return (
        <Card className="flex flex-col gap-4">
            <SectionTitle>Members</SectionTitle>
            {members.length === 0 && <EmptyState>No members yet.</EmptyState>}
            <ul className="flex flex-col gap-1 text-sm">
                {members.map((member) => (
                    <li key={member.id}>
                        <span className="text-zinc-900">{member.name}</span>{' '}
                        <span className="text-zinc-500">{member.email}</span>
                    </li>
                ))}
            </ul>
            {others.length > 0 && (
                <Form
                    action={`/projects/${project.id}/members`}
                    method="post"
                    options={{ preserveScroll: true }}
                    className="flex items-end gap-2"
                >
                    {({ errors, processing }) => (
                        <>
                            <Field label="Add a member" error={errors.user_id} className="flex-1">
                                <select name="user_id" className={inputClass}>
                                    {others.map((user) => (
                                        <option key={user.id} value={user.id}>
                                            {user.name}
                                        </option>
                                    ))}
                                </select>
                            </Field>
                            <button type="submit" disabled={processing} className={buttonClass}>
                                Add
                            </button>
                        </>
                    )}
                </Form>
            )}
        </Card>
    );
}

function Files({ project, attachments }: { project: Project; attachments: Attachment[] }) {
    return (
        <Card className="flex flex-col gap-4">
            <SectionTitle>Files</SectionTitle>
            {attachments.length === 0 && <EmptyState>No files yet.</EmptyState>}
            <ul className="flex flex-col gap-1 text-sm">
                {attachments.map((attachment) => (
                    <li key={attachment.id} className="flex justify-between gap-2">
                        <a
                            href={`/projects/${project.id}/attachments/${attachment.id}`}
                            className="truncate text-teal-800 hover:underline"
                        >
                            {attachment.name}
                        </a>
                        <span className="shrink-0 text-zinc-500">{bytes(attachment.size)}</span>
                    </li>
                ))}
            </ul>
            <Form
                action={`/projects/${project.id}/attachments`}
                method="post"
                resetOnSuccess
                options={{ preserveScroll: true }}
                className="flex flex-col gap-3"
            >
                {({ errors, processing }) => (
                    <>
                        <Field label="Upload a file" error={errors.file}>
                            <input type="file" name="file" className="text-sm text-zinc-600" />
                        </Field>
                        <button type="submit" disabled={processing} className={`${buttonClass} self-start`}>
                            Upload
                        </button>
                    </>
                )}
            </Form>
        </Card>
    );
}

function Jobs({ project }: { project: Project }) {
    return (
        <Card className="flex flex-col gap-3">
            <SectionTitle>Jobs</SectionTitle>
            <p className="text-sm text-zinc-600">
                These run on the queue. Each job carries the tenant, so it works on this tenant's database.
            </p>
            <Form action={`/projects/${project.id}/digest`} method="post" options={{ preserveScroll: true }}>
                {({ processing }) => (
                    <button type="submit" disabled={processing} className={secondaryButtonClass}>
                        Mail the digest to the members
                    </button>
                )}
            </Form>
            <Form action={`/projects/${project.id}/export`} method="post" options={{ preserveScroll: true }}>
                {({ processing }) => (
                    <button type="submit" disabled={processing} className={secondaryButtonClass}>
                        Export the tasks
                    </button>
                )}
            </Form>
            <a href={`/projects/${project.id}/export`} className="text-sm text-teal-800 hover:underline">
                Download the last export
            </a>
        </Card>
    );
}
