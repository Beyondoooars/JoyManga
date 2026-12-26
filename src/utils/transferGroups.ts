import type { DownloadTaskState } from '../bindings.ts'
import type { ProgressData, ProgressesPaneTabName } from '../types.ts'

type ChapterTask = [number, ProgressData]

export interface TransferGroup {
  comicId: number
  title: string
  total: number
  completed: number
  failed: number
  entries: ChapterTask[]
}

const stateOrder: Record<DownloadTaskState, number> = {
  Downloading: 0,
  Pending: 1,
  Paused: 2,
  Failed: 3,
  Completed: 4,
  Cancelled: 5,
}

export function groupTransfers(tasks: Iterable<ChapterTask>, tab: ProgressesPaneTabName): TransferGroup[] {
  const groups = new Map<number, TransferGroup>()
  for (const [chapterId, task] of tasks) {
    if (task.state === 'Cancelled') continue
    let group = groups.get(task.comic.id)
    if (!group) {
      group = { comicId: task.comic.id, title: task.comic.name, total: 0, completed: 0, failed: 0, entries: [] }
      groups.set(task.comic.id, group)
    }
    group.total++
    if (task.state === 'Completed') group.completed++
    if (task.state === 'Failed') group.failed++
    if ((tab === 'completed') === (task.state === 'Completed')) group.entries.push([chapterId, task])
  }

  const compare = (a: ChapterTask, b: ChapterTask) =>
    tab === 'completed'
      ? (b[1].updatedSeq ?? 0) - (a[1].updatedSeq ?? 0) || b[0] - a[0]
      : stateOrder[a[1].state] - stateOrder[b[1].state] ||
        (a[1].createdSeq ?? 0) - (b[1].createdSeq ?? 0) ||
        a[0] - b[0]
  const visible = [...groups.values()].filter((group) => group.entries.length > 0)
  for (const group of visible) group.entries.sort(compare)
  return visible.sort((a, b) => compare(a.entries[0], b.entries[0]))
}
