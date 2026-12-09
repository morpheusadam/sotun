import { createContext } from 'react'

/** One choice of the invite dialog: a name people understand and the roles it grants. */
export interface RolePreset {
  value: string
  roles: string[]
}

export const BUILTIN_PRESETS: RolePreset[] = ['owner', 'admin', 'member'].map((r) => ({ value: r, roles: [r] }))

/** Apps replace the invite choices through `<App roles={...}>`; labels are the `role.<name>` messages. */
export const RolePresetsContext = createContext<RolePreset[]>(BUILTIN_PRESETS)
