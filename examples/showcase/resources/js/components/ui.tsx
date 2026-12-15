import type { ReactNode } from 'react';

import type { Usage } from '@/types';

export function Card({ children, className = '' }: { children: ReactNode; className?: string }) {
    return <div className={`rounded-xl border border-zinc-200 bg-white p-6 shadow-sm ${className}`}>{children}</div>;
}

export function PageHeader({ title, actions }: { title: string; actions?: ReactNode }) {
    return (
        <div className="flex items-center justify-between gap-4">
            <h1 className="text-2xl font-semibold text-zinc-900">{title}</h1>
            {actions}
        </div>
    );
}

export function SectionTitle({ children }: { children: ReactNode }) {
    return <h2 className="mb-3 font-medium text-zinc-900">{children}</h2>;
}

interface FieldProps {
    label: string;
    error?: string;
    help?: ReactNode;
    className?: string;
    children: ReactNode;
}

export function Field({ label, error, help, className = '', children }: FieldProps) {
    return (
        <label className={`flex flex-col gap-1.5 text-sm ${className}`}>
            <span className="font-medium text-zinc-700">{label}</span>
            {children}
            {help && <span className="text-zinc-500">{help}</span>}
            {error && <span className="text-red-600">{error}</span>}
        </label>
    );
}

export const inputClass =
    'rounded-lg border border-zinc-300 px-3 py-2 text-zinc-900 shadow-xs focus:border-teal-600 focus:ring-2 focus:ring-teal-600/20 focus:outline-none';

export const buttonClass =
    'inline-flex items-center justify-center rounded-lg bg-teal-700 px-4 py-2 text-sm font-medium text-white shadow-xs hover:bg-teal-800 disabled:opacity-50';

export const secondaryButtonClass =
    'inline-flex items-center justify-center rounded-lg border border-zinc-300 bg-white px-3 py-1.5 text-sm font-medium text-zinc-700 shadow-xs hover:bg-zinc-50 disabled:opacity-50';

export const dangerButtonClass =
    'inline-flex items-center justify-center rounded-lg bg-red-700 px-4 py-2 text-sm font-medium text-white shadow-xs hover:bg-red-800 disabled:opacity-50';

const tones = {
    teal: 'bg-teal-100 text-teal-800',
    amber: 'bg-amber-100 text-amber-800',
    red: 'bg-red-100 text-red-800',
    zinc: 'bg-zinc-100 text-zinc-600',
};

export function Badge({ tone = 'zinc', children }: { tone?: keyof typeof tones; children: ReactNode }) {
    return <span className={`rounded-full px-2.5 py-0.5 text-xs font-medium ${tones[tone]}`}>{children}</span>;
}

export function PaidBadge({ paid }: { paid: boolean }) {
    return <Badge tone={paid ? 'teal' : 'amber'}>{paid ? 'paid' : 'unpaid'}</Badge>;
}

export function EmptyState({ children }: { children: ReactNode }) {
    return <p className="py-8 text-center text-sm text-zinc-500">{children}</p>;
}

export function UsageList({ usage }: { usage: Usage[] }) {
    if (usage.length === 0) {
        return <EmptyState>No usage yet this month.</EmptyState>;
    }

    return (
        <dl className="divide-y divide-zinc-100 text-sm">
            {usage.map((item) => (
                <div key={item.kind} className="flex justify-between py-2">
                    <dt className="font-mono text-zinc-600">{item.kind}</dt>
                    <dd className="font-medium text-zinc-900">{item.count}</dd>
                </div>
            ))}
        </dl>
    );
}
