import { Form } from '@inertiajs/react';

import { Card, EmptyState, Field, SectionTitle, buttonClass, inputClass, secondaryButtonClass } from '@/components/ui';
import type { Project, Task, User } from '@/types';

export default function TaskList({ project, tasks, users }: { project: Project; tasks: Task[]; users: User[] }) {
    return (
        <Card className="flex flex-col gap-4">
            <SectionTitle>Tasks</SectionTitle>
            {tasks.length === 0 && <EmptyState>No tasks yet.</EmptyState>}
            <ul className="divide-y divide-zinc-100">
                {tasks.map((task) => (
                    <TaskRow key={task.id} task={task} />
                ))}
            </ul>
            <Form
                action={`/projects/${project.id}/tasks`}
                method="post"
                resetOnSuccess
                options={{ preserveScroll: true }}
                className="flex flex-wrap items-end gap-3 border-t border-zinc-100 pt-4"
            >
                {({ errors, processing }) => (
                    <>
                        <Field label="New task" error={errors.title} className="flex-1">
                            <input name="title" className={inputClass} />
                        </Field>
                        <Field label="Assignee" error={errors.assignee_id}>
                            <select name="assignee_id" defaultValue="" className={inputClass}>
                                <option value="">Nobody</option>
                                {users.map((user) => (
                                    <option key={user.id} value={user.id}>
                                        {user.name}
                                    </option>
                                ))}
                            </select>
                        </Field>
                        <button type="submit" disabled={processing} className={buttonClass}>
                            Add task
                        </button>
                    </>
                )}
            </Form>
        </Card>
    );
}

function TaskRow({ task }: { task: Task }) {
    return (
        <li className="flex flex-col gap-2 py-3">
            <div className="flex items-center gap-3">
                <Form action={`/tasks/${task.id}`} method="put" options={{ preserveScroll: true }}>
                    {({ processing }) => (
                        <>
                            <input type="hidden" name="done" value={task.done ? 'false' : 'true'} />
                            <button
                                type="submit"
                                disabled={processing}
                                aria-label={task.done ? 'Mark as not done' : 'Mark as done'}
                                className={`flex size-5 items-center justify-center rounded border text-xs ${
                                    task.done
                                        ? 'border-teal-700 bg-teal-700 text-white'
                                        : 'border-zinc-300 bg-white hover:border-teal-600'
                                }`}
                            >
                                {task.done && '✓'}
                            </button>
                        </>
                    )}
                </Form>
                <span className={task.done ? 'text-zinc-400 line-through' : 'text-zinc-900'}>{task.title}</span>
                <span className="ml-auto text-sm text-zinc-500">{task.assignee?.name ?? 'Nobody'}</span>
            </div>
            <div className="ml-8 flex flex-col gap-1.5">
                {task.comments?.map((comment) => (
                    <p key={comment.id} className="text-sm text-zinc-600">
                        <span className="font-medium text-zinc-800">{comment.user?.name}</span> {comment.body}
                    </p>
                ))}
                <Form
                    action={`/tasks/${task.id}/comments`}
                    method="post"
                    resetOnSuccess
                    options={{ preserveScroll: true }}
                    className="flex flex-wrap items-center gap-2"
                >
                    {({ errors, processing }) => (
                        <>
                            <input name="body" placeholder="Comment on this task" className={`${inputClass} flex-1 text-sm`} />
                            <button type="submit" disabled={processing} className={secondaryButtonClass}>
                                Comment
                            </button>
                            {errors.body && <span className="w-full text-sm text-red-600">{errors.body}</span>}
                        </>
                    )}
                </Form>
            </div>
        </li>
    );
}
