/** A track row's button is named by its title, then its file; this finds it by the file. */
export const rowNamed = (file: string): RegExp =>
  new RegExp(`(^|, )${file.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(, unsaved changes)?$`);
