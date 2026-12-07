import type { RegistryOverrides } from '../registry/context'

/**
 * App-level overrides: replace any widget, cell, view renderer or add custom pages here.
 * Keys:
 *   widgets['type:money']              every money field
 *   widgets['crm.deal.amount']         one field (app.model.field)
 *   widgets['my-widget']               referenced from a view as `widget: my-widget`
 *   cells[...]                         same keys, for table/card display
 *   views['kind:list']                 every list view
 *   views['crm.deals.board']           one view (app.viewKey)
 *   views['my-renderer']               referenced from a view as `renderer: my-renderer`
 *   pages['crm/reports']               custom page at #/crm/p/reports
 */
export const appOverrides: RegistryOverrides = {}
