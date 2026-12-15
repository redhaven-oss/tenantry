import { Form, Head, usePage } from '@inertiajs/react';

import { Field, buttonClass, inputClass } from '@/components/ui';
import type { SharedProps } from '@/types';

export default function Login() {
    const { tenant } = usePage<SharedProps>().props;
    const title = tenant ? (tenant.name ?? tenant.id) : 'Central admin';

    return (
        <div className="flex min-h-screen items-center justify-center bg-zinc-50 px-4 font-sans">
            <Head title="Log in" />
            <div className="w-full max-w-sm rounded-xl border border-zinc-200 bg-white p-8 shadow-sm">
                <h1 className="text-xl font-semibold text-zinc-900">{title}</h1>
                <p className="mb-6 text-sm text-zinc-500">
                    The users of a tenant log in on its host. The staff log in on the central host.
                </p>
                <Form action="/login" method="post" className="flex flex-col gap-4" resetOnError={['password']}>
                    {({ errors, processing }) => (
                        <>
                            <Field label="Email" error={errors.email}>
                                <input type="email" name="email" autoComplete="username" className={inputClass} />
                            </Field>
                            <Field label="Password" error={errors.password}>
                                <input
                                    type="password"
                                    name="password"
                                    autoComplete="current-password"
                                    className={inputClass}
                                />
                            </Field>
                            <label className="flex items-center gap-2 text-sm text-zinc-600">
                                <input type="checkbox" name="remember" value="true" /> Remember me
                            </label>
                            <button type="submit" disabled={processing} className={buttonClass}>
                                Log in
                            </button>
                        </>
                    )}
                </Form>
            </div>
        </div>
    );
}
