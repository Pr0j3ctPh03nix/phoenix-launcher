import rawSections from "./sections.json";

export interface NoteSectionMeta {
  cls: string;
  rank: number;
  iconPath: string;
}

export type NoteSectionKey = keyof typeof rawSections.sections;

export const NOTE_SECTIONS: Record<NoteSectionKey, NoteSectionMeta> = rawSections.sections;

const aliasEntries: Record<string, NoteSectionKey> = {};
for (const [k, v] of Object.entries(rawSections.aliases)) {
  if (v in NOTE_SECTIONS) {
    aliasEntries[k] = v as NoteSectionKey;
  }
}

export const NOTE_SECTION_ALIASES: Readonly<Record<string, NoteSectionKey>> = aliasEntries;
