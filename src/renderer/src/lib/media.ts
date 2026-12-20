/** Address the page can load for a studio:// file (saved projects keep the studio:// form). */
export const mediaUrl = (u: string): string => u.replace(/^studio:\/\//, 'http://studio.localhost/')
