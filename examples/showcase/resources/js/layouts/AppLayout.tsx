import { usePage } from '@inertiajs/react';
import type { ReactNode } from 'react';

import Shell from '@/layouts/Shell';
import type { SharedProps } from '@/types';

const links = [
    { href: '/dashboard', label: 'Dashboard' },
    { href: '/projects', label: 'Projects' },
    { href: '/invoices', label: 'Invoices' },
];

export default function AppLayout({ children }: { children: ReactNode }) {
    const { name, tenant } = usePage<SharedProps>().props;

    return (
        <Shell brand={tenant?.name ?? tenant?.id ?? name} home="/dashboard" links={links}>
            {children}
        </Shell>
    );
}
