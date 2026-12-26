// Sample call graph for the code explorer. No Unreal installation is required.

// Stand in for the movement integration step.
void ApplyVelocity() {}

// Stand in for the direction update.
void UpdateHeading() {}

// Run both steps for a frame of live or recorded input.
void SimulateMovement(float /* DeltaTime */)
{
	UpdateHeading();
	ApplyVelocity();
}

// Drive the same simulation from the normal update loop.
void TickComponent()
{
	SimulateMovement(0.016f);
}

// Drive the same simulation from recorded input.
void ReplayInput()
{
	SimulateMovement(0.033f);
}
