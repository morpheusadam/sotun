import { ListView } from '../views/ListView'
import { FormView } from '../views/FormView'
import { KanbanView } from '../views/KanbanView'
import { CalendarView } from '../views/CalendarView'
import { defaultCells } from './cells'
import { mergeRegistry, type Registry, type RegistryOverrides } from './context'
import { defaultWidgets } from './widgets'

export const defaultRegistry: Registry = {
  widgets: defaultWidgets,
  cells: defaultCells,
  views: {
    'kind:list': ListView,
    'kind:form': FormView,
    'kind:kanban': KanbanView,
    'kind:calendar': CalendarView,
  },
  pages: {},
}

/** Default registry with the app's overrides layered on top. */
export function createRegistry(...overrides: RegistryOverrides[]): Registry {
  return mergeRegistry(defaultRegistry, ...overrides)
}
