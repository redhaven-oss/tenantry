import { Form, Head } from '@inertiajs/react';

import { Card, Field, PageHeader, buttonClass, inputClass } from '@/components/ui';
import AppLayout from '@/layouts/AppLayout';

export default function Create() {
    return (
        <AppLayout>
            <Head title="New project" />
            <PageHeader title="New project" />
            <Card className="max-w-xl">
                <Form action="/projects" method="post" className="flex flex-col gap-4">
                    {({ errors, processing }) => (
                        <>
                            <Field label="Name" error={errors.name}>
                                <input name="name" className={inputClass} />
                            </Field>
                            <Field label="Description" error={errors.description}>
                                <textarea name="description" rows={4} className={inputClass} />
                            </Field>
                            <label className="flex items-center gap-2 text-sm text-zinc-600">
                                <input type="checkbox" name="public" value="true" /> Show on the public roadmap
                            </label>
                            <button type="submit" disabled={processing} className={buttonClass}>
                                Save project
                            </button>
                        </>
                    )}
                </Form>
            </Card>
        </AppLayout>
    );
}
