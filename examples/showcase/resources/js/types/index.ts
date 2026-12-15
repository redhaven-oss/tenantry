export interface SharedProps {
    name: string;
    tenant: { id: string; name: string | null } | null;
    auth: { user: { name: string; email: string } | null };
    [key: string]: unknown;
}

export interface User {
    id: number;
    name: string;
    email: string;
}

export interface Project {
    id: number;
    name: string;
    description: string;
    public: boolean;
    created_at: string;
    tasks?: Task[];
    tasks_count?: number;
    members_count?: number;
}

export interface Task {
    id: number;
    project_id: number;
    assignee_id: number | null;
    title: string;
    done: boolean;
    project?: Project;
    assignee?: User | null;
    comments?: Comment[];
}

export interface Comment {
    id: number;
    user_id: number;
    body: string;
    created_at: string;
    user?: User;
}

export interface Attachment {
    id: number;
    project_id: number;
    name: string;
    size: number;
    created_at: string;
}

export interface Invoice {
    id: string;
    tenant_id: string;
    number: string;
    period: string;
    total_cents: number;
    paid: boolean;
    created_at: string;
}

export interface InvoiceLine {
    id: string;
    invoice_id: string;
    description: string;
    quantity: number;
    amount_cents: number;
}

export interface Usage {
    kind: string;
    count: number;
}

export interface Company {
    id: string;
    name: string | null;
    plan: 'free' | 'pro' | null;
    domains: string[];
    down: boolean;
    url: string | null;
}
