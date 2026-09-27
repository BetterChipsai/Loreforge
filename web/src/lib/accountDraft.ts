export interface AccountDraft {
  username: string
  displayName: string
  password: string
  confirm: string
}

export const emptyDraft: AccountDraft = { username: '', displayName: '', password: '', confirm: '' }

/** Client-side check before submitting; the server validates again. */
export function passwordsMatch(draft: Pick<AccountDraft, 'password' | 'confirm'>): boolean {
  return draft.password === draft.confirm
}
