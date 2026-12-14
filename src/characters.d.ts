export type CharacterId = string;
export const CHARACTER_IDS: string[];
export function registerCharacters(packages: {id: string; name: string}[]): void;
export function isCharacterId(value: unknown): value is CharacterId;
export function characterName(id: string | null | undefined): string;
