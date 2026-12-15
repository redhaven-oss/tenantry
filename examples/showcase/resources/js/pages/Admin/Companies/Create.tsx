import { Form, Head } from '@inertiajs/react';

import { Card, Field, PageHeader, SectionTitle, buttonClass, inputClass } from '@/components/ui';
import AdminLayout from '@/layouts/AdminLayout';

export default function Create() {
    return (
        <AdminLayout>
            <Head title="New company" />
            <PageHeader title="New company" />
            <Card className="max-w-xl">
                <p className="mb-6 text-sm text-zinc-600">
                    A company is a tenant. Saving it gives it a new UUID as its ID, makes its database, runs the tenant
                    migrations, and adds its owner.
                </p>
                <Form action="/admin/companies" method="post" className="flex flex-col gap-4">
                    {({ errors, processing }) => (
                        <>
                            <Field label="Name" error={errors.name}>
                                <input name="name" className={inputClass} />
                            </Field>
                            <Field
                                label="Domain"
                                error={errors.domain}
                                help={
                                    <>
                                        A label such as <code>hooli</code> serves <code>hooli.localhost</code>. A
                                        domain such as <code>projects.hooli.localhost</code> serves itself.
                                    </>
                                }
                            >
                                <input name="domain" className={inputClass} />
                            </Field>
                            <Field label="Plan" error={errors.plan}>
                                <select name="plan" defaultValue="free" className={inputClass}>
                                    <option value="free">free</option>
                                    <option value="pro">pro</option>
                                </select>
                            </Field>
                            <div className="mt-2 border-t border-zinc-100 pt-4">
                                <SectionTitle>Owner</SectionTitle>
                                <div className="flex flex-col gap-4">
                                    <Field label="Name" error={errors.owner_name}>
                                        <input name="owner_name" className={inputClass} />
                                    </Field>
                                    <Field label="Email" error={errors.owner_email}>
                                        <input type="email" name="owner_email" className={inputClass} />
                                    </Field>
                                    <Field label="Password" error={errors.owner_password}>
                                        <input
                                            type="password"
                                            name="owner_password"
                                            autoComplete="new-password"
                                            className={inputClass}
                                        />
                                    </Field>
                                </div>
                            </div>
                            <button type="submit" disabled={processing} className={buttonClass}>
                                Create the company
                            </button>
                        </>
                    )}
                </Form>
            </Card>
        </AdminLayout>
    );
}
