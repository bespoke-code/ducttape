---
name: musk-algorithm
description: Reason about any problem with Musk's algorithm, the 5-step design process of Elon Musk - question the requirements, delete, simplify, speed up, automate, always in this order. It fits a feature, a bug, a process or a whole project, and helps most with large, complicated and tangled problems. Use it when the user asks for Musk's or Elon's algorithm, Musk's or Elon's method, the 5 steps, or an audit of what to question, delete, simplify or automate. Also use it before work starts on a feature or a problem, to audit the brief first.
---

# Musk's algorithm

The order is the point. Each step prevents work on something that the step before it removes. Do not optimize, speed up or automate a thing before you know that it must exist.

This is a way to reason about any problem: a feature, a bug, a process or a whole project. It helps most when the problem is large, complicated or tangled.

- Start with the brief. Question each requirement in it and delete what nobody needs before any work starts. Then build only what is left.
- Go only as far as the problem needs. For a simple request, such as one more button, Question the requirements and Delete are often enough, and a few sentences can cover them.
- For a tangled problem, do all the steps in full.

This file holds only the method. Find the facts about the project again each time, and never write them here.

## Before the first step

1. Learn the current state. In a project, get the newest code and read its rules, its product description, its open work and its latest changes, as far as they touch the problem.
2. Find the tools, checks and skills that are available, and use them.
3. Audit without changing anything. Give the user a ranked list for Question the requirements and one for Delete. Support each point with evidence that you looked at, and say what you did not check.

Make the lists for Simplify, Speed up and Automate only when you get to each of them, from what is left at that time. An earlier list plans work on things that Delete can remove.

Always call a step by its name, never by its number, also when you talk to the user.

Then do the steps that the problem needs, one by one. For each step, clarify the open points with the user, build what they agreed to, and close the step before you start the next.

## The steps

### 1. Question the requirements

Every requirement is wrong to some degree, whoever gave it.

- Find the person behind each requirement. A team, a document or "best practice" is not a person.
- Ask that person why it is needed, and what happens without it.
- Question written decisions and requirements from experts too. Do it once, with a reason, and then respect the answer.

### 2. Delete

- Remove each part, feature, process and check that no confirmed requirement needs. "Just in case" is not a reason to keep something.
- If you do not have to put back at least 10% of what you deleted, you did not delete enough.
- Make each deletion easy to undo. Ask the user before you delete something that users can see or that holds data.

### 3. Simplify

- Work only on what is left after Delete.
- When code is tangled, first find which part must own the data. To move code between files does not untangle it.
- Prove that the behavior stayed the same: compare the results before and after.

### 4. Speed up

- Measure how long it takes to get from an idea to a result that a user has. Shorten the longest wait first.
- To gain speed, never skip a check that is still needed, and never accept less reliable results.

### 5. Automate

- Automate last, and only a problem that really occurred and that nobody catches today.
- Prefer a design that makes the problem impossible to a check that finds it.
- Say when each automatic check runs and who reads the result.

## Close each step

Tell the user what changed, what you did not check, and what is left. When a later step shows that an earlier answer was wrong, go back to that step.
