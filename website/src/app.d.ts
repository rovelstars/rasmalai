// See https://svelte.dev/docs/kit/types#app.d.ts
// for information about these interfaces
/// <reference types="vite/client" />
declare global {
	namespace App {
		interface Error {
			code?: string;
			message: string;
		}
		// interface Locals {}
		// interface PageData {}
		// interface PageState {}
		interface Platform {
			env?: Record<string, string | undefined> & { CHUNKS?: unknown };
		}
	}
}

export {};
