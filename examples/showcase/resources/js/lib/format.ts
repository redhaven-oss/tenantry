const usd = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' });

export function dollars(cents: number): string {
    return usd.format(cents / 100);
}

export function bytes(size: number): string {
    if (size < 1024) {
        return `${size} B`;
    }

    return size < 1024 * 1024 ? `${(size / 1024).toFixed(1)} KB` : `${(size / 1024 / 1024).toFixed(1)} MB`;
}

export function day(timestamp: string): string {
    return timestamp.slice(0, 10);
}
