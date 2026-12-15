import type { ReactNode } from 'react';

import Shell from '@/layouts/Shell';

const links = [
    { href: '/admin/companies', label: 'Companies' },
    { href: '/admin/invoices', label: 'Invoices' },
];

export default function AdminLayout({ children }: { children: ReactNode }) {
    return (
        <Shell brand="Central admin" home="/admin/companies" links={links}>
            {children}
        </Shell>
    );
}
