export interface JsDocTag {
	kind: string;
	name: string;
	text: string;
}

export interface JsDoc {
	description: string;
	tags: JsDocTag[];
}

export interface DocFn {
	name: string;
	sig: string;
	docs: JsDoc;
	origin?: string;
}

export interface DocField {
	name: string;
	ty: string;
	docs: JsDoc;
}

export interface DocMethod {
	name: string;
	sig: string;
	docs: JsDoc;
}

export interface DocClass {
	name: string;
	docs: JsDoc;
	origin?: string;
	init: string | null;
	fields: DocField[];
	methods: DocMethod[];
}

export interface DocVariant {
	name: string;
	payload: string[];
	docs: JsDoc;
}

export interface DocEnum {
	name: string;
	docs: JsDoc;
	origin?: string;
	variants: DocVariant[];
}

export interface DocConst {
	name: string;
	ty: string;
	docs: JsDoc;
	origin?: string;
}

export interface DocModule {
	name: string;
	docs: JsDoc;
	functions: DocFn[];
	classes: DocClass[];
	enums: DocEnum[];
	constants: DocConst[];
}

const GENERATED_PREFIX = 'gen.';

export function isGeneratedModule(name: string): boolean {
	return name.length > GENERATED_PREFIX.length && name.startsWith(GENERATED_PREFIX);
}

export function displayModuleName(name: string): string {
	if (isGeneratedModule(name)) return name.slice(GENERATED_PREFIX.length);
	return name;
}
