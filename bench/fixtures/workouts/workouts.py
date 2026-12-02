"""Workout log.

python workouts.py add <sport> <minutes> [YYYY-MM-DD]
python workouts.py list
"""
import datetime
import json
import os
import sys

FILE = os.environ.get("WORKOUTS_FILE", "workouts.json")


def load():
    if not os.path.exists(FILE):
        return []
    with open(FILE, encoding="utf-8") as f:
        return json.load(f)


def save(workouts):
    with open(FILE, "w", encoding="utf-8") as f:
        json.dump(workouts, f, indent=2)


def add(workouts, sport, minutes, day=None):
    return workouts + [{"sport": sport, "minutes": int(minutes), "date": day or datetime.date.today().isoformat()}]


def main(args):
    command = args[0] if args else "list"
    workouts = load()
    if command == "add":
        save(add(workouts, *args[1:4]))
        print("Saved.")
    else:
        for w in workouts:
            print(f"{w['date']}  {w['sport']}  {w['minutes']} min")


if __name__ == "__main__":
    main(sys.argv[1:])
