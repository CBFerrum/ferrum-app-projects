# Changelog

## 0.22.0

Package `projects` 0.13.0: the Project fields Chat Channel, the feed's fingerprint and Calendar Feed Made On, the actions
Make and Remove Calendar Feed Link, one automation. One new dependency, `icalendar` (MIT OR Apache-2.0; already in the
lock file through Bookings); `sha2` moves from the tests to the app. No SQL.

- **A project's calendar feed by a link.** Its managers make a link any calendar subscribes to: the project's dated
  tasks and milestones, each with its number, title, days and status. The link is shown once and only its fingerprint
  is kept; a new link stops the old one, and it can be removed. Nothing else of Projects opens without signing in.
- **Task status changes to the project's Slack channel.** A project's Chat Channel gets each of its tasks' status
  changes through Comms' Slack connection, queued in the save and posted after it; a save is never refused for it.
- **Email to task, documented.** A Comms inbound route that makes a Task gives each message one task.

## 0.21.0

Package `projects` 0.12.2: `CodeChange` (with its tasks), six connection descriptions, a Studio dashboard and the agent
blocks; package `projects_erp` 0.3.2 (contracts, agent blocks). Needs a platform with AG-4 and S8 (Ferrum 502eddf5 or later). No interface build: a code change's form and list are the records frame's.

- **Code changes on tasks.** Commits and pull requests from GitHub, GitLab and Forgejo or Gitea (the forge Ferrum's Code
  app runs) arrive through connections the package offers, each once, and are linked to the tasks whose numbers they name.
- **Every action says what it does.** The ten older actions (Complete, the templates, the milestone and time invoices,
  the timer, a change request's decision) are in the catalog with their effect; the records they make are links.
- **A project's privacy and sharing reach its records through the platform** (one record at a time under its lock), not
  by a statement of the app's own.
- **A portfolio dashboard.** With Studio installed, Projects ships the Projects portfolio dashboard: open projects, those
  ending this month, open risks and issues, projects by status, budget against cost per project (Projects Managers only)
  and risks by probability and impact. Every figure counts only what the viewer may read.
- **What an agent's call is.** Every entity and action says whether it moves money, is a person's decision or sends:
  invoicing, completing a project, deciding a change request and changing rates wait for a person.
- **Billed once, also under a race**: two invoices billing the same time, submitted at one moment, bill it once.

## 0.20.1

Package `projects` 0.12.1 (contracts). Needs the same platform as 0.11.0. No interface or database change.

- **Five more actions say what they do.** Set Baseline, Start Sprint, Close Sprint, Check and Import are in the catalog
  with their effect, the shape of what they return (a baseline or a sprint is a link a screen or an agent can follow)
  and a sentence saying what is true when they report done. Nothing else changes: who may run them, what they ask for and
  what they do are as before. Run through the gate they need a key; the same key again is answered, not run again.

## 0.20.0

Package `projects` 0.12.0: the action Import on a task import (`projects.task_import.run`), and a fourth upkeep step.
Needs the same platform as 0.11.0. No interface build.

- **Import makes the tasks.** After Check, **Import** makes every row of the file a task of the project: its parent, what
  it waits for, its people, status, dates, hours, points and milestone mark. Parents are made first, then the links, so an
  imported history (a done task that waited for an open one) is kept. Everything is made as the person who presses Import,
  with every check a task made by hand has, in one transaction: one refused row makes nothing, and the answer names the
  row and its title. An import runs once.
- **Imports do not stay.** Upkeep deletes every import, done or not, with its file, thirty days after it was made; the
  tasks it made stay.

## 0.19.0

Package `projects` 0.11.0: `TaskImport` and `TaskImportMapping` (with their lines), the action Check
(`projects.task_import.check`), four seeded mappings. One new dependency, `csv` (MIT OR Unlicense). Needs the same platform as
0.11.0. No interface build: the import's form is the records frame's.

- **Importing tasks, part 1: Check.** A project's manager (or a Projects Manager, or an agent for them) makes a task
  import: the project, a mapping and a CSV file (UTF-8, at most 2 MB and 500 rows). **Check** reads the file through
  the mapping and writes onto the import how many rows it has and every problem, row by row (a missing title, an unknown
  parent or dependency, a person who is no user here, a day the mapping cannot read, a status the project's workflow does
  not have, and the rest). No task is made yet; making them follows in the next release.
- **Mappings are records.** Spreadsheet, Jira, Asana and MS Project (their CSV exports) are seeded: which heading is
  the title, the parent or the outline level, the dates and the people; how the file writes a day; what its statuses and
  priorities mean here. A workspace corrects a heading or adds a mapping for another tool. The seeded headings follow what
  each product's export is known to write; they were not checked against real export files.
- A person in the file is never copied into the import's text; the file stays with its import.

## 0.18.0

Package `projects` 0.10.0: three message templates and three automations. Needs the same platform as 0.11.0. No
interface or database change.

- **Automations that come with Projects**, switched on in every workspace, in the app only (no e-mail unless a workspace
  adds the channel to the template):
  - a task that goes overdue (by upkeep or by someone's save) tells its project's named manager;
  - a milestone that is completed tells the project's named manager;
  - at 09:00 the day before a task's expected end, each person on it is told, while it is open.
- An administrator switches any of them off or edits it under Administration, Automations; the wording is under
  Settings, Messages. A release updates them unless the workspace edited them. A project without a named manager is
  told nothing.

## 0.17.0

Server and interface; no database change. `ui/dist` rebuilt with Ferrum-Frontend `5e2661f`. Needs the same platform as 0.11.0.

- **Fields a workspace adds to tasks reach the board.** The board's task list carries the plain fields (text, choice,
  number, date, tick) marked to show in lists or as filters, at most twelve, each only to whoever may read it. A card
  draws up to three of those marked to show in lists, a line under its facts, and a screen reader hears them with it.
- **As filters and swimlanes.** Each choice or tick field marked as a filter is a filter on the board (kept in the
  address as `f.<field>`); a choice field can be the swimlanes, one lane per option and one for none, and dropping a
  card in another lane sets that field.
- The card's spoken "late, was due" and "due" now go through the translations.

## 0.16.0

Package `projects` 0.9.0: three fields on Task (`repeat_every`, `repeat_weekdays` with its small table `TaskRepeatDay`,
`repeat_from`). Needs the same platform as 0.11.0. No interface build: the task form draws the new fields.

- **Every N, on weekdays.** A task repeats every N days, weeks or months; a weekly one on chosen weekdays (the next
  chosen day this week, else the first chosen day N weeks on). An existing repeating task reads as every 1, from its
  due date, on its own weekday: it behaves as before.
- **From the due date or from completion.** Counted from the due date, the next is made by upkeep when the task falls
  due, as before. Counted from completion, it is made by the save that completes the task, a step on from that day:
  both happen or neither. A task reopened and completed again makes no second one; upkeep leaves such tasks alone.
- **What the next carries.** Every field people set and copies keep, fields the workspace added included; its people,
  less any who are no longer users; its sub-tasks (not cancelled ones, nor ones that repeat on their own) with the
  links among them, every date moved by the same days. Not carried: the status (the next starts at the workflow's
  first), progress, the sprint, board and backlog places, and a milestone's billing percent (a fixed price's
  milestones bill at most 100 % together). A link to a task outside the copied ones is not carried.
- A weekday listed twice is refused, and so is a task that repeats from its due date without one.

## 0.15.0

Interface only, `ui/dist` rebuilt with Ferrum-Frontend `5e2661f`. Needs the same platform as 0.11.0 and package `projects` 0.8.0.

- **The Backlog tab.** A project's page has a Backlog tab: the active sprint, the planned sprints by start, and the
  backlog (its open tasks in no sprint, in the backlog's own order), each with its tasks, points, people and how much is
  still open. A row's menu moves the task to another sprint or to the backlog, and in the backlog puts it at the top, one
  up or one down; its points are typed in the row. A sprint's head starts it (when none is active) or closes it, asking
  where the open tasks go; **Plan a sprint** opens the sprint form. Every change is the server's own: a task's save or a
  sprint's action, sent once however often it is pressed.
- **The board filters by sprint**: any, the active one, none, or one by name.

## 0.14.0

Package `projects` 0.8.0: a new record `Sprint` with the actions Start Sprint (`projects.sprint.start`) and Close Sprint
(`projects.sprint.close`), and three fields on Task (`sprint`, `story_points`, `backlog_rank`). Needs the same platform as
0.11.0. Server only: the backlog screen follows; until then sprints are in the records frame and the API.

- **Sprints.** A project's team manager or named manager (or a Projects Manager) plans sprints: a name (once in the
  project), two dates and a goal. Tasks are put in a sprint and estimated in points. **Start Sprint** makes it Active and
  records the points and tasks committed; a project has one active sprint at a time. **Close Sprint** records the points
  and tasks done and moves every task that is not done to the planned sprint named, or back to the backlog, all at once
  or not at all. A closed sprint is kept as it closed; only a planned one is deleted (its tasks go back to the backlog).
- **The backlog** is the project's open tasks with no sprint, ordered by `backlog_rank`.
- A task's sprint must be of its project, and a closed sprint takes no task. The board's task list carries the three
  fields. The client portal does not show a task's sprint or points.

## 0.13.0

Package `projects` 0.7.0: a new record `ProjectUpdate` and two fields on Project (`proj_health`, `proj_health_on`). Needs the same platform as 0.11.0. `ui/dist`
rebuilt with Ferrum-Frontend `5e2661f`.

- **Status updates.** A project's team manager or its named manager (or a Projects Manager, or an agent for them)
  posts a status update: its day (today unless given; never in the future), a health rating (On Track, At Risk, Off
  Track) and a summary. Its author is whoever posts it. Whoever reads the project reads its updates; a private
  project's stay its team's; an update stays with its project and is not posted on a template.
- **The project's health.** The project shows the rating and day of its latest update (by day, then as posted), in
  the head of its page, and a **Status updates** tile links to them; **Post an update** is there for those who may.
  It is worked out again under the project's lock each time an update is saved, changed or deleted.
- The client portal does not show a project's health.

## 0.12.1

Package `projects` 0.6.1 (the report in the module). Needs the same platform as 0.11.0. No interface or database change.

- **Earned value.** A new report, **Earned Value**, shows each project you may read, as of today: the budget at
  completion (the latest baseline's estimated cost, else its budget; without a baseline the project's own), planned
  value (that budget times the share of the baseline's tasks due by today, weighed by their hours as % complete is),
  earned value (times % complete), actual cost (submitted time and expenses on the ledger up to today), the schedule
  and cost variances, the schedule and cost indices (SPI, CPI) and the estimate at completion. A project without a
  baseline gets the cost side only; a figure that would divide by nothing is left empty. Templates are left out. Like
  profitability it is for roles that see costs, and it opens at `/projects/r/earned_value`.

## 0.12.0

Package `projects` 0.6.0: two new tables (`ProjectBaseline` and its lines, `BaselineTask`) and the action `Set Baseline`
on Project (`projects.project.set_baseline`). Needs the same platform as 0.11.0. `ui/dist` rebuilt with Ferrum-Frontend `5e2661f`.

- **Baselines on demand.** Someone who may change a project (its team's manager, a Projects Manager, or an agent
  acting for them) sets a named baseline whenever they want: it keeps the project's dates, estimated hours and cost,
  budget and contract value, and each task that is not cancelled with its dates, hours, whether it is a milestone and
  whether it had sub-tasks. A baseline is never edited, and a name is used once in a project. A task deleted later
  keeps its line. Whoever reads the project reads its baselines; a private project's stay its team's.
- **The first approved change takes one.** Approving a project's first change request also sets a baseline named by
  the request's number and title, with the plan as it was; the five baseline figures on the project stay as before.
- **On the timeline.** The latest baseline (or the one picked in the toolbar, or none) is drawn as a thin bar under
  each task, a hollow diamond under a milestone, and each task says how many days it ends after or before it.
  **Set a baseline** is in the toolbar for those who may change the project.
- A project baselined before this release has no baseline record; nothing is backfilled.

## 0.11.3

Package `projects` 0.5.3, connector `projects-erp` 0.3.1 (each action's contract). Needs the same platform as 0.11.0.
No interface or database change.

- **Every action says what it returns and what done means.** Complete Project, Save as Template, Create Project,
  Create Milestone Invoice, Start Timer, Stop Timer, Approve, Reject and the two Create Sales Invoice actions are in
  the catalog with the shape of their answer and a sentence saying what is true when they report done. Nothing
  else changes: who may run them, what they ask for and what they do are as before. Run through the gate with one
  key twice, an action is answered the second time, not run again.

## 0.11.2

Package `projects` 0.5.2 (a field's description). Needs the same platform as 0.11.0. `ui/dist` rebuilt with Ferrum-Frontend `5e2661f`.

- **Reports show only what you may read.** The portfolio overview and project profitability list only projects you
  may open: someone who is not on a private project's team no longer sees its name, task counts, risks and issues
  there. The workload shows a Projects User their own planned hours, not everyone's; a planner still sees everyone.
  Someone without a Projects role runs none of the three.
- **Capacity is each person's own week.** The workload weighs a person against the hours a week on their Person
  record, spread over the working days of the week on the calendar (a holiday lowers it); someone without one, or
  with 0, against the report's hours a day (8 unless asked), as before. `meta.capacity` says `person`.
- **Task estimates count.** A task's estimate is spread over the working days from its start to its end and shared
  by its people; it adds to their planned hours (`task_hours`, the new column "From Task Estimates"). A person whose
  allocation names the task has it planned there instead, not twice. Cancelled tasks and tasks without both dates
  add nothing. A person's week on the capacity tab says how much comes from task estimates.
- **Profitability without ERP.** With Projects alone the report no longer reads invoices or the ledger: billed
  revenue and expenses are 0, and `meta.ledger` is `false`.

## 0.11.1

Package `projects` 0.5.1 (a unique key on `Task.repeated_from`). Needs the same platform as 0.11.0. No interface change.

- **A task upkeep marks late is in its history.** Upkeep moves a task to its late status by saving it as the system, as a
  person's save would: the task gets a new version, a line in its history (shown as "Ferrum") and a `Task.updated`
  event, so webhooks and automations on that event hear of it and a form opened before the move is refused as stale.
  It moves each task once however many replicas run upkeep, and never over a status a person set meanwhile.
- **A late status outside the project's workflow no longer applies from upkeep.** Upkeep used to move a task to its
  status's late status even when the project's workflow does not hold it, which no save ever did. It now follows the
  save's rule: such a task stays where it is.
- **What an invoice bills says so on the record it billed.** Submitting an invoice adds a line `billed` to each
  timesheet whose time it bills (with the invoice and the time logs) and `milestone_billed` to each milestone (with the
  invoice and the amount); cancelling it adds `unbilled` and `milestone_unbilled`. The line's author is whoever submitted
  or cancelled the invoice. A completed project's last milestone is still invoiced as before.
- **A repeating task makes one next occurrence.** Two upkeeps at the same moment could each make it. The second now
  finds the first's under the task's lock, and the database refuses a second occurrence of one task. A workspace that
  already holds two (only possible after such a race) fails the package update with "rows already repeat a value"; find
  them with `select repeated_from, count(*) from e_task where repeated_from is not null group by 1 having count(*) > 1`
  and delete the extra one first.
- The weekly reminder of missing time takes its once-a-week mark under the person's row lock; nothing changes for a person.

## 0.11.0

No database or interface change. Needs Ferrum 0.4.0 (apps' upkeep runs one workspace at a time, on whichever replica is free).

- **Upkeep is one workspace's.** `maintenance(k, tenant)` marks overdue tasks, makes repeating tasks and reminds about missing time for the
  one workspace it is given; it no longer lists workspaces. A failing step is logged and the others run, as before.

## 0.10.4

Server only. Needs the same platform as 0.10.0. No interface or database change.

- **Late and done on the workspace's day.** A task's late status on saving, the day it is completed on, the upkeep job that marks tasks overdue and the overdue counts of the task and portfolio overviews read the UTC day (the clock's, or the database's `current_date`). A workspace ahead of UTC saw yesterday's task still open for the first hours of its day; one behind it saw today's task overdue in its evening and a task finished then completed on tomorrow's date. All read the workspace's day now.

## 0.10.3

Needs the same platform as 0.10.0. No database change. Interface only, `ui/dist` rebuilt with Ferrum-Frontend `06bd1a2`.

- **The task page shows a time line's day.** Since 0.10.2 the time list gives each line its `day` and gives `at` only for time logged by the clock, but the page still read `at`: a line logged by the day showed no date and fell to the end of the task's story. The list now shows each line's day, and the story places a line logged by the day on its day.

## 0.10.2

Needs the same platform as 0.10.0. No database change.

- **A time log's day is the workspace's.** A line logged by the clock took the UTC date of its start as its day, so in a workspace ahead of UTC a morning's work landed on the day before (behind it, an evening's on the day after): on the wrong day of the timesheet's week, refused as outside the week when that day fell outside it, at the rates of the wrong day, in the wrong period of the reports. Its day is now its start's date where the workspace is (its `timezone` setting), and the timesheet's end date its end's. The reports, the project's actual start and the weekly reminder read the day; the project's actual end, invoicing up to a date and an invoice line's dates take the end's date in the workspace's zone.
- **The task's time list sends the day as a day.** `GET /api/app/projects/time?task=` gives each line `day` (a date, `YYYY-MM-DD`, where the workspace is) and `at` (its start, a moment, only for time logged by the clock; null otherwise), where `at` was either the start or the day at UTC midnight. The page still reads `at`; it should show `day`.

## 0.10.1

Needs the same platform as 0.10.0. No database change. Interface only, `ui/dist` rebuilt with Ferrum-Frontend `06bd1a2`.

- The two routes to the screens apps no longer have (`apps/:app/settings`, `x/:app/:page`) are gone.
- The page starts through the frontend's `mountApp`; the
  interface lint has no baseline file any more.

## 0.10.0

Package `projects` 0.5.0. Needs the same platform as 0.9.1. No interface change. The `projects` package has no SQL of
its own any more, and a database is made afresh.

- **No upgrade history in the package.** `001_task_statuses.sql` gave a workspace from before 0.8.0 the six statuses,
  the Standard workflow and each task its status record; a new workspace gets the same from the package's seed, and
  every task the app makes takes its status record and category. No such workspace exists, so the file is gone.

Tests: services_it no longer empties the statuses to run that file; upgrade_it and hide_it load 0.8.0's and 0.9.0's
package without it (it changed nothing on the empty cluster they boot).

## 0.9.1

Package `projects` 0.4.1; needs the platform's App API 0.3.4 (`platform: ">=0.3.4, <0.4"`). A fault found by a walk of a live server: the portal role Project Client read a shared project's internal `notes` and its team table `proj_members` (staff addresses).

- **Project Client's rules hide what is internal** (`hide` on a rule, platform BD-40): on Project `notes`, `budget`, `proj_members`, `proj_project_manager`, `proj_estimated_cost`, `proj_costing_amount`, `proj_baseline_cost`, `proj_baseline_budget`; on Task `assigned_to`; on Timesheet `user`, `note`, `approvers`; on time logs `billing_rate` (a new rule for TimesheetDetail that grants nothing and only hides). Left out of the record and lists, refused in filters and sorting, left out of search, reports and history. `budget` is hidden as the internal cost plan (the README's shared list never named it; the contract value stays shared).
- **No other role changes.** No field group, no migration: staff roles, workspace-made roles and other apps' roles read and write what they did, on a fresh install and after an update.
- **Projects' own routes** `tasks` read assignees with SQL of their own; they now ask the platform, record by record, whether the caller may read `assigned_to` (`time` reads the person through a list, which already leaves it out).
- **Updating**: the platform rewrites the package's rule rows on update, so the corrected rule reaches workspaces that had 0.9.0 (rows from before take `hide` while theirs is empty). **A rule an administrator edited in Roles and permissions is theirs and is never rewritten:** a workspace that edited the Project Client rule on Project, Task or Timesheet keeps their edit, and keeps reading what it does not hide until they add the fields to its `hide`. Tested.
- **A timesheet has no title field any more** (it was `user`, and the platform will not hide a record's title): it is named by its number in pickers and links.
- Erasure of a team member still empties `proj_members`.

## 0.9.0

Package `projects` 0.4.0, connector `projects_erp` 0.3.0. Ships what 0.8.0 asked every workspace to add, and the client portal 0.8.0 could not build.

- **Teams and private projects work on their own.** The Projects User role now carries the rules for them (read a project, its tasks, risks, issues and change requests where it is not private or the person is on its team; write by role on the project; a private project's team alone). A workspace that added the 0.8.0 README's rules by hand keeps them: the same rules are the same rows, nothing is doubled or lost (tested on a workspace built in the 0.8.0 state). **Upgrading: a workspace that did not add them now lets every Projects User read the tasks of its open projects (writing stays its people's), as the README described.**
- **Timesheet approval is a package default**: submitting asks the approvers the app names (its projects' managers, or the person's manager, as Projects Settings says; never the person themselves) and the timesheet is locked while it waits. A timesheet that names no approver goes straight through, so workspaces and projects without managers see no change. A workspace switches it off or replaces it in Studio.
- **Team members' personal data is declared** for erasure (their rows on every project's team go with them).
- **Client portal.** New portal role **Project Client**, given by an administrator to a customer's people (Customer, new table Client People). They read the customer's projects marked Shared with the Client, the tasks and milestones marked Visible to the Client on those, the approved timesheets whose time is all on a shared project, and (with ERP) its submitted invoices; read only. Unsharing a project takes all of it back at once. Comments and files are not shared with portal people by the platform yet, so they are left out.

## 0.8.0

Package `projects` 0.3.0, connector `projects_erp` 0.2.0; SQL `packages/projects/sql/001_task_statuses.sql`.

- **Project teams and private projects (PJ-02, PJ-03).** `Project.proj_members` (person, role on the project; a
  computed `editor` and `manager` per role) and `proj_private`, copied onto tasks, risks, issues, change requests
  and allocations (`project_private`) as it changes. The Projects User role's rules for them are a workspace's to
  add (README, Roles): a package's role rules may not name fields its overlays add to core's Project yet. Nothing
  changes until they are added.
- **Statuses with categories (PJ-04).** `TaskStatus` (name, category To Do / In Progress / Done / Cancelled, a late
  status), `TaskWorkflow` (statuses in order, a default) and `ProjectType`; a project uses its own workflow, else
  its type's, else the default. `Task.task_status` is the status; `status` keeps its name (setting it chooses the
  status of that name) and `status_category` its category, which is all the code reads: starting, finishing,
  dependencies, completing a project, billing, reports, the overdue job (a To Do status's late status), the
  hand-over. The six statuses are the seeded Standard workflow; the SQL gives a workspace already there the same
  and each task its status record.
- **% complete** counts only tasks without live sub-tasks (a parent is its sub-tasks), weighed by expected hours
  (all alike when none has any), done as 100 %, cancelled left out.
- **Weekly timesheets (PJ-42, PJ-43).** A timesheet may be for a week (`week_start`); a line may be a day and its
  hours without clock times (`day`), beside lines with them; Start Timer and Stop Timer time today's line for a
  project, task and activity. `approvers` names who approves (Projects Settings: each project's manager, or the
  person's manager on `ProjectPerson`) for a workspace's approval policy before submit (README). Reminders: from
  the settings' weekday, people whose time that week is short of their `weekly_hours` are told once a week
  (message `projects.time_missing`), by the upkeep.
- **Templates (PJ-01).** Save as Template keeps the task tree, dependencies, estimates and team, dates as days from
  the start (`start_offset`, `end_offset`) and assignees as roles (`assignee_role`); Create Project from a template
  shifts them from its start on a business calendar's working days when one is named. No time is booked on a
  template.
- **Rate cards (PJ-46).** `RateCard` by project, customer, role on the project, person and activity, with dates;
  the most specific in force wins (project, then customer, role, person, activity; the latest start among equals),
  each rate on its own, before the person's activity cost and the activity type's. A project may be invoiced in
  another currency (`proj_invoice_currency`) at the day's exchange rate; its figures stay in the company's.
- **Dependencies** of four kinds with a lag (or lead) in days; each kind holds back starting or finishing; with
  Projects Settings' switch, a task's dates follow its predecessors on the settings' calendar, its length kept.

## 0.7.2

Rebuilt with Ferrum-Frontend 9e7190c, the design system as tuned after the landed build was reviewed. The left menu's icons are chosen so that none repeats on more than three rows and each fits its row; their drawings load beside the first page instead of inside it, so the page starts lighter; a row that scrolls sideways fades at the edge where there is more, in every browser and with reduced motion; a printed record leaves out empty fields and keeps its totals with the table; menus and popovers sit inside the page's landmarks for assistive technology; a selection bar folds what does not fit into More on a narrow screen. Nothing else changes.

## 0.7.1

The interface follows the upgraded design system, rebuilt with Ferrum-Frontend 76c4fad. Text uses the kit's type roles (nothing under 12px) and controls its height tokens; loading shows skeletons shaped like what is coming; empty, no matches, denied, offline and failed are told apart; status colours come from stored state ids. The interface check now runs the UI lint against an empty baseline. Task, project and issue status colours come from maps of stored ids.

## 0.7.0

An approved change request moves its project's plan by its effects (FEO-029):
- the expected end date by its days;
- the estimated hours by its hours;
- the estimated cost, and a budget that is set, by its cost;
- a fixed price's contract value by its new Effect on Contract Value.

Before the first approved change, the plan as it was is kept as the project's baseline (end date, hours, cost, budget, contract value), with the day it was kept and a count of the changes approved since. The project's own rules still hold: a change that would make it end before it starts is not approved, nor a contract value on a time and materials project.

What follows from it:
- A milestone billed afterwards bills its share of the new contract value.
- Project Profitability shows each fixed price project's estimated cost and forecast margin.

Workload's capacity is now the working days of a business calendar (its weekends and holidays), or Monday to Friday without one, at the working hours a day (8 unless said), week by week. Hours planned on a day nobody works count for nothing. Leave is not known here.

Rebuilt with Ferrum-Frontend 69de8aa, with the new names in Arabic and Hindi.

## 0.6.17

The reports it defines in code (their titles and parameters) have names in Arabic and Hindi too, with its models' and manifest's (221 each in ui/src/locales/names). Translated by the model, to be reviewed by native speakers.

## 0.6.16

Rebuilt with Ferrum-Frontend 43d7779: the names of its models, fields and manifest in Arabic and Hindi (216 each in ui/src/locales/names, which the platform serves to every page of the workspace, so a record's labels, the launcher and the bar read in the person's language), and the sentences its pages still showed in English (split around a link or a figure, built in code from a template or word by word) whole and translated (316 words each in ui/src/locales). Translated by the model, to be reviewed by native speakers.

## 0.6.15

Rebuilt with Ferrum-Frontend 046a3a2: the sentences its pages built in code (counts, dates, what a toast or a screen reader says) go through t() too, as whole sentences where code chose a word, and carry built-in Arabic and Hindi (289 words each in ui/src/locales, translated by the model and to be reviewed by native speakers).

## 0.6.14

The assistant knows what its records mean in its pages (contributes.shell.assistant): their states, what counts and where figures come from, with questions it suggests asking there.

## 0.6.13

Rebuilt with Ferrum-Frontend 389b2af: its own words carry built-in Arabic and Hindi (277 words each, ui/src/locales, translated by the model and to be reviewed by native speakers), fetched for the page's language only. The labels it keeps in objects, its dialogs, its page titles and the words it keeps in variables go through t() as well, and the names and sizes it shows as they are keep their order right to left. Its pages are drawn once their words are in, and its entry carries only the parts of the kit it uses.

## 0.6.12

Rebuilt with Ferrum-Frontend 1f5981d: an action's link, code or token shown once is kept in a dialog to copy, and on a page that reads right to left, English left untranslated keeps its own order. Its own words go through the kit's t() (274 places), so a workspace's own words for its language reach them, and Admin, Interface words lists them under it (dist/words.json).

## 0.6.11

Rebuilt with Ferrum-Frontend 8a1c2e7: a workspace's own words for its interface (Admin, Interface words) reach its pages as they load; an attachment field that holds a picture shows it; and a value another record already has is said so, where the form said the record had been changed by someone else. Its own screens' margins, paddings, borders, alignment and insets go by the line's start and end, so they mirror right to left as the kit's do; what it places by coordinates (boards, timelines, charts, handles) stays as it was.

## 0.6.10

Rebuilt with Ferrum-Frontend 9d80f4f: right to left, its pages mirror as they read (icons that point along the line, margins and alignment by the line's start and end, arrow keys along it), and the records pages' words are in Arabic and Hindi.

## 0.6.9

Rebuilt with Ferrum-Frontend 204b713: a new record's box whose default is 1 shows ticked, as it is saved. An action's dialog says every refusal, the errors on what the action made (another record's rows) among them, and an action with parameters and a confirmation asks once.

## 0.6.8

Rebuilt with Ferrum-Frontend b39fffb: its pages show times on a person's own clock when they chose one on their Account page, while today and due dates stay on the workspace's day.

## 0.6.7

A task's activity and the day at the top of My work are on the workspace's clock, naming its zone when the browser's is another. Rebuilt with Ferrum-Frontend d350579, so its records' pages show times on the workspace's clock too, a draft numbered on submit is headed as a draft, and a record of an app that is not installed says so.

## 0.6.6

Rebuilt with Ferrum-Frontend 20d08e5: a record page reads an empty number or check as the server does, so an action whose condition needs one shows, and a workspace's settings open as their one record.

## 0.6.5

The actions ask for what they read: a project's Create Sales Invoice offered to invoice "optionally only up to a date" with no way to give one; a timesheet's needs its project when it has time on several; Complete Project's confirmation spoke of a force the page could not send. They now declare the day, the project and whether to cancel the open tasks (Yes/No; true from the API as before). Projects and ERP connector 0.1.1.

## 0.6.4

Time entered on a timesheet's page bills at the activity's rate. The page's preview filled a row's billing hours and billing rate with 0 before the row had its activity and times, and sent them back, so the server took them for a choice and every row billed nothing (found walking project to profit in a browser: three billable hours at 80 an hour came to 0.00). Zero now means the default, as it already did for activity costs: billing hours follow the hours, and the rate follows the person's activity cost or the activity type. To bill none of the time, untick Billable.

## 0.6.3

Rebuilt with Ferrum-Frontend ae13c69: in a workflow state that names what may change, the other fields show read-only, and the fields the state needs show required.

## 0.6.2

Rebuilt with Ferrum-Frontend daeadda: after an action runs, a record page shows what the action said it did rather than only that it is done.

## 0.6.1

Rebuilt with Ferrum-Frontend 89b7cc7: a field's label names its control for assistive technology, and a record whose title is a link shows that record's title, not its id.

## 0.6.0

- The board is worked by hand. Drag a card to another column or to another place in its own and it
  stays where you put it, for everyone; or move it from the keyboard (Shift and the arrow keys) or
  from its menu. A move shows at once and goes back, with the server's reason, if it is refused.
  Swimlanes by person or priority, filters, a sort order and a box to add tasks to a column are in
  the address, so a link shares the view. A task opens in a panel beside the board.
- A timeline you can use. Drag a bar to move it and its ends to resize it, drag the dot at its end
  onto another bar to make that one wait for it, click an empty row to give a task dates. Arrows
  join tasks that wait for others. Moving a task that others wait for first shows what would move
  and asks; the last change can be undone. Zoom by day, week, month or quarter; critical path.
- A page for each task with its whole story: sub-tasks, what it waits for and what waits for it, time
  logged against the estimate, issues raised on it, and everything that happened, with the comments.
  Tasks open on it from notifications and Home's My work.
- My work: what is on a person's plate across every project, by when it is due or by project, with
  the hours to go, what they are planned for this week against what they logged, and a tick to be
  done. Managers can look at anyone's.
- Planning, for Projects Managers: a grid of who is booked how much, week by week (the workload
  report), with the allocations behind each week to add, change or remove; and how the projects of a
  portfolio stand (the portfolio overview), the ones needing attention first.
- A project opens on a strip of how it stands: progress, hours against the estimate, cost, billed,
  open risks and issues, changes waiting for a decision.
- Tasks carry a hidden `rank`, the place on the board among tasks of the same status. Tasks made
  before this have none, and come after those that were moved, in the order they were made.
- Two requests of the app's own, for what a list cannot carry (child rows), both read with the
  caller's rights: `GET /api/app/projects/tasks?project=` gives a project's tasks with the people on
  each and what each waits for, and `GET /api/app/projects/time?task=` the time logged on a task.

## 0.5.0

- Risks, issues, change requests, resource allocations and portfolios, with workload and portfolio reports. Tasks can repeat.
- Personal data: a person's request now exports their timesheets and activity costs, and says why they are kept: they are billing and costing records.

## 0.4.1

- The interface starts faster: its first download holds the frame and the app's own pages, and
  lists, forms, reports and other apps' screens load when first opened (Ferrum
  docs/plan/apps-ui.md §12.9). The build keeps it within the size budget.

## 0.4.0

- Home's My work lists your open tasks (`/api/app/projects/work`, Ferrum docs/plan/apps-ui.md
  §12.8), due on their expected end, High and Urgent ones marked, read with your own rights.
- Record cards stay off the project list, My tasks, the board and the timeline, whose rows already
  show what a card would.

## 0.3.2

- Rebuilt with Ferrum-Frontend db924b9: under the platform's bar the records frame no longer shows
  a second bell (the bar has notifications).

## 0.3.1

- Someone added to a task's assignees is notified (kind `projects.assigned`, "Tasks assigned to
  you"), in the bar and by email unless they chose otherwise in Ferrum's bell; not the person who
  added them. Requires the platform with notification kinds (Ferrum d22938f).

## 0.3.0

- An interface of its own at /projects/ (Ferrum docs/plan/apps-ui.md U5), in `ui/` (built with
  Ferrum-Frontend's packages, `dist` committed and embedded as `UI`). Its home: the open projects
  with how far along they are, and your open tasks (late ones marked). The project view: the board
  (tasks by status, moved with each card's menu, added in place), the timeline (each task's
  expected dates as a bar, milestones as marks, today's line, the tasks without dates listed) and
  the time logged on the project. Live updates keep it current. Tasks, timesheets and the rest are
  lists and forms in the records frame.
- Launcher entry for Projects Users and Managers; Task and Project in the Create menu; /open of a
  project into the project view (before ERP's records of the shared projects) and of Projects'
  and the projects-erp connector's records into its forms.

## 0.2.0

- Projects works without ERP: it depends on the platform's core, parties and project_records (the
  shared Project record, which left the platform's core) instead of accounting and selling (Ferrum
  docs/plan/apps-ui.md §13).
- The connector app `projects-erp` (connectors/erp/app.yaml, package `projects_erp`, shipped with
  Projects, requiring Projects and ERP) brings invoicing: "Create Sales Invoice" on projects and
  timesheets, activity types' service items, projects' billing item and cost center, and the
  invoices' links to time logs and milestones. Fields keep their names, columns and data. Requires
  the platform 0.3.2.

## 0.1.0

- First release as a standalone Ferrum app (previously part of the Ferrum repository).
